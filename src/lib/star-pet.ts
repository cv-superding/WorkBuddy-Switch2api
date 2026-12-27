// Previous releases stored a keepsake here. Only read existing cards.
export const STAR_PET_STORAGE_KEY = "wb-switch:star-pet:v1";

export interface StarPet {
  id: string;
  emoji: string;
  name: string;
}

export interface StarPetClaim {
  claimedAt: string;
  starsAtClaim: number;
  petId: string;
}

export const STAR_PETS: readonly StarPet[] = [
  { id: "comet-cat", emoji: "🐱", name: "彗星猫" },
  { id: "nebula-pup", emoji: "🐶", name: "星云小狗" },
  { id: "moon-rabbit", emoji: "🐰", name: "月光兔" },
  { id: "orbit-fox", emoji: "🦊", name: "轨道狐" },
  { id: "starlight-dragon", emoji: "🐲", name: "星光龙" },
];

interface StorageLike {
  getItem(key: string): string | null;
}

function storage(): StorageLike | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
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
