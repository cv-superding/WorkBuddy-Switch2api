const PROFILE_KEY = "wb-switch.sidebar-profile.v1";
export const MAX_NAME_LENGTH = 32;
export const MAX_AVATAR_SIZE = 5 * 1024 * 1024;
export const AVATAR_TYPES = ["image/jpeg", "image/png", "image/webp"];
export const AVATAR_PRESETS = ["initial", "pup", "mountain", "sprout", "moon"] as const;
export type AvatarPreset = (typeof AVATAR_PRESETS)[number];

export interface SidebarProfile {
  followAccount: boolean;
  customName: string;
  avatar: AvatarPreset | "photo";
  photo: string;
}

export const defaultProfile: SidebarProfile = {
  followAccount: true, customName: "", avatar: "initial", photo: "",
};

function normalizedName(value: unknown) {
  const name = typeof value === "string" ? value.trim() : "";
  return name.length <= MAX_NAME_LENGTH ? name : "";
}

export function profileName(profile: SidebarProfile, account: string) {
  return (profile.followAccount === false && normalizedName(profile.customName)) || account.trim() || "WorkBuddy";
}

function isPhoto(value: unknown): value is string {
  if (typeof value !== "string" || value.length > 256 * 1024) return false;
  const match = /^data:image\/(png|webp);base64,([A-Za-z0-9+/]+={0,2})$/.exec(value);
  if (!match || match[2].length < 32 || match[2].length % 4 !== 0) return false;
  // Check the image signature without decoding the entire thumbnail on startup.
  const header = atob(match[2].slice(0, 24));
  return match[1] === "png"
    ? header.startsWith("\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR")
    : header.startsWith("RIFF") && header.startsWith("WEBPVP8", 8);
}

function normalizeProfile(raw: Partial<SidebarProfile>): SidebarProfile {
  const customName = normalizedName(raw.customName);
  const photo = isPhoto(raw.photo) ? raw.photo : "";
  const preset = AVATAR_PRESETS.find(key => key === raw.avatar) ?? "initial";
  return {
    customName, photo,
    followAccount: raw.followAccount !== false || !customName,
    avatar: raw.avatar === "photo" && photo ? "photo" : preset,
  };
}

export function readProfile(): SidebarProfile {
  try {
    const raw = JSON.parse(localStorage.getItem(PROFILE_KEY) || "null");
    return raw ? normalizeProfile(raw) : { ...defaultProfile };
  } catch {
    return { ...defaultProfile };
  }
}

export function saveProfile(profile: SidebarProfile): SidebarProfile {
  const normalized = normalizeProfile(profile);
  // Recover damaged fields on read, but never silently replace a selection on save.
  if (typeof profile.customName !== "string" || profile.customName.trim() !== normalized.customName ||
      profile.followAccount !== normalized.followAccount || profile.avatar !== normalized.avatar ||
      profile.photo !== normalized.photo) {
    throw new TypeError("Invalid sidebar profile");
  }
  localStorage.setItem(PROFILE_KEY, JSON.stringify(normalized));
  return normalized;
}

// Re-encode only the square thumbnail. The original photo and its metadata stay out of storage.
export async function avatarThumbnail(file: File): Promise<string> {
  if (!AVATAR_TYPES.includes(file.type) || !file.size || file.size > MAX_AVATAR_SIZE) {
    throw new Error("Invalid avatar file");
  }
  const url = URL.createObjectURL(file);
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const { naturalWidth: width, naturalHeight: height } = image;
    const side = Math.min(width, height);
    if (!side || width * height > 32_000_000) throw new Error("Invalid image dimensions");
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 192;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Canvas unavailable");
    context.imageSmoothingQuality = "high";
    context.drawImage(image, (width - side) / 2, (height - side) / 2, side, side, 0, 0, 192, 192);
    const thumbnail = canvas.toDataURL("image/webp", 0.9);
    if (!isPhoto(thumbnail)) throw new Error("Cannot encode avatar");
    return thumbnail;
  } finally {
    URL.revokeObjectURL(url);
  }
}
