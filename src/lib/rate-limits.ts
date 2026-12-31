import type { RateLimitEntry } from "./types";

type RateLimitEdition = "domestic" | "international";

interface RateLimitAccount {
  uid?: string | null;
  edition?: string | null;
}

function validEdition(value: unknown): value is RateLimitEdition {
  return value === "domestic" || value === "international";
}

/**
 * Only a record emitted with both an account UID and an edition can belong to a card.
 * Legacy records stay visible in the unconfirmed section and never fall back to the
 * currently signed-in account.
 */
export function isConfirmedRateLimit(entry: RateLimitEntry): entry is RateLimitEntry & {
  uid: string;
  edition: RateLimitEdition;
  confirmed: true;
} {
  return entry.confirmed === true
    && typeof entry.uid === "string"
    && entry.uid.trim().length > 0
    && validEdition(entry.edition);
}

export function rateLimitsForAccount(
  entries: RateLimitEntry[] | undefined,
  account: RateLimitAccount,
  now = Date.now(),
): RateLimitEntry[] {
  const uid = account.uid?.trim();
  const edition = account.edition;
  if (!uid || !validEdition(edition)) return [];
  return (entries ?? []).filter((entry) =>
    isConfirmedRateLimit(entry)
    && entry.uid.trim() === uid
    && entry.edition === edition
    && entry.resetAt > now,
  );
}

export function unconfirmedRateLimits(
  entries: RateLimitEntry[] | undefined,
  now = Date.now(),
): RateLimitEntry[] {
  return (entries ?? []).filter((entry) => !isConfirmedRateLimit(entry) && entry.resetAt > now);
}
