export const GITHUB_OWNER = "cv-superding";
export const GITHUB_REPO = "WorkBuddy-Switch2api";
export const GITHUB_REPOSITORY_URL = `https://github.com/${GITHUB_OWNER}/${GITHUB_REPO}`;
export const GITHUB_REPOSITORY_API_URL = `https://api.github.com/repos/${GITHUB_OWNER}/${GITHUB_REPO}`;
export const GITHUB_RELEASE_URL = `${GITHUB_REPOSITORY_URL}/releases/latest`;

/** Preserve an explicitly cleared proxy so the backend does not reuse a saved one. */
export function updateCheckProxyArg(proxy?: string): string | null {
  return proxy === undefined ? null : proxy.trim();
}

/** Manual checks and installation use the same explicit proxy; startup uses saved config. */
export function resolveUpdateProxy(
  explicitProxy: string | undefined,
  configuredProxy: string | undefined,
): string | undefined {
  const selected = explicitProxy === undefined ? configuredProxy : explicitProxy;
  return selected?.trim() || undefined;
}

/** 在桌面端通过 Tauri opener 打开，在 webui 端打开新标签页。 */
export async function openReleaseUrl(url = GITHUB_RELEASE_URL): Promise<void> {
  const isWebui = typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window);
  if (isWebui) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  const { openUrl } = await import("@tauri-apps/plugin-opener");
  await openUrl(url);
}
