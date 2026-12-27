import type { AccountMeta, AppStatus, CurrentAccount } from "./types";

export const EDITION_TAB_KEY = "wb-switch.edition-tab";

export function preferredEdition(): "domestic" | "international" {
  try {
    return localStorage.getItem(EDITION_TAB_KEY) === "international" ? "international" : "domestic";
  } catch {
    return "domestic";
  }
}

export function accountEdition(search: string, fallback = preferredEdition()) {
  const tab = new URLSearchParams(search).get("tab");
  return tab === "international" || tab === "domestic" ? tab : fallback;
}

function plaintext(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function isInternational(edition?: string | null): boolean {
  return edition === "international";
}

/** A nonempty UID is authoritative; email must never select another account. */
export function isWorkbuddyCurrent(account: AccountMeta, status: AppStatus | null | undefined): boolean {
  const current = isInternational(account.edition) ? status?.currentInternational : status?.current;
  const uid = plaintext(current?.uid);
  // Old records may use their UID as the local ID, but never ignore a conflicting UID.
  return Boolean(uid && (plaintext(account.uid) || plaintext(account.id)) === uid);
}

/** Prefer saved plaintext display fields, but only for the same UID and edition. */
export function currentAccountLabel(
  accounts: readonly AccountMeta[],
  current: CurrentAccount | null | undefined,
  edition: string,
): string {
  if (!current) return "";
  const uid = plaintext(current.uid);
  const sameEdition = (account: AccountMeta) => isInternational(account.edition) === isInternational(edition);
  const matched = uid
    ? accounts.find((account) => sameEdition(account) && plaintext(account.uid) === uid) ??
      accounts.find((account) => sameEdition(account) && !plaintext(account.uid) && plaintext(account.id) === uid)
    : undefined;
  return plaintext(matched?.nickname) || plaintext(matched?.email) ||
    plaintext(current.nickname) || plaintext(current.email) || uid;
}
