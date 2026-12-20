import { GITHUB_REPOSITORY_API_URL } from "./update";

export const STAR_PET_STORAGE_KEY = "wb-switch:star-pet:v1";

export interface StarPet {
  id: string;
  emoji: string;
  name: string;
  color: string;
}

export interface StarPetClaim {
  claimedAt: string;
  starsAtClaim: number;
  petId: string;
}

export const STAR_PETS: readonly StarPet[] = [
  { id: "comet-cat", emoji: "🐱", name: "彗星猫", color: "from-sky-100 to-indigo-100" },
  { id: "nebula-pup", emoji: "🐶", name: "星云小狗", color: "from-violet-100 to-fuchsia-100" },
  { id: "moon-rabbit", emoji: "🐰", name: "月光兔", color: "from-amber-100 to-orange-100" },
  { id: "orbit-fox", emoji: "🦊", name: "轨道狐", color: "from-rose-100 to-orange-100" },
  { id: "starlight-dragon", emoji: "🐲", name: "星光龙", color: "from-emerald-100 to-cyan-100" },
];

interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function storage(): StorageLike | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

export function petForStarCount(stars: number): StarPet {
  const index = Math.abs(Math.trunc(stars)) % STAR_PETS.length;
  return STAR_PETS[index] ?? STAR_PETS[0];
}

export function readStarPetClaim(store: StorageLike | null = storage()): StarPetClaim | null {
  if (!store) return null;
  try {
    const value: unknown = JSON.parse(store.getItem(STAR_PET_STORAGE_KEY) ?? "null");
    if (!value || typeof value !== "object") return null;
    const claim = value as Partial<StarPetClaim>;
    const claimedAt = claim.claimedAt;
    const starsAtClaim = claim.starsAtClaim;
    const petId = claim.petId;
    if (
      typeof claimedAt !== "string" ||
      typeof starsAtClaim !== "number" ||
      !Number.isInteger(starsAtClaim) ||
      starsAtClaim < 0 ||
      typeof petId !== "string" ||
      !STAR_PETS.some((pet) => pet.id === petId)
    ) {
      return null;
    }
    return { claimedAt, starsAtClaim, petId };
  } catch {
    return null;
  }
}

export function saveStarPetClaim(claim: StarPetClaim, store: StorageLike | null = storage()): boolean {
  if (!store) return false;
  try {
    store.setItem(STAR_PET_STORAGE_KEY, JSON.stringify(claim));
    return true;
  } catch {
    return false;
  }
}

/**
 * GitHub exposes the repository total publicly, but not the caller's personal
 * star status or a trustworthy per-user ordinal without OAuth. This count is
 * therefore a commemorative snapshot, not a verified "Nth star" identity.
 */
export async function fetchPublicStarCount(signal?: AbortSignal): Promise<number> {
  const response = await fetch(GITHUB_REPOSITORY_API_URL, {
    headers: { Accept: "application/vnd.github+json" },
    signal,
  });
  if (!response.ok) throw new Error(`GitHub API ${response.status}`);
  const payload: unknown = await response.json();
  const count =
    payload && typeof payload === "object" && "stargazers_count" in payload
      ? (payload as { stargazers_count?: unknown }).stargazers_count
      : null;
  if (!Number.isInteger(count) || (count as number) < 0) {
    throw new Error("GitHub 返回的 Star 数无效");
  }
  return count as number;
}

export function createStarPetClaim(starsAtClaim: number, now = new Date()): StarPetClaim {
  return {
    claimedAt: now.toISOString(),
    starsAtClaim: Math.max(0, Math.trunc(starsAtClaim)),
    petId: petForStarCount(starsAtClaim).id,
  };
}
