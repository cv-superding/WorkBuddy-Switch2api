import { createStore } from "zustand/vanilla";
import type { DownloadEvent } from "@tauri-apps/plugin-updater";
import type { UpdateInfo } from "./types";

export type UpdatePhase = "idle" | "checking" | "downloading" | "verifying" | "ready" | "installing" | "installed" | "error";

export interface UpdatePackage {
  version: string;
  currentVersion: string;
  body?: string;
  download: (onEvent: (event: DownloadEvent) => void, options: { timeout: number }) => Promise<void>;
  install: () => Promise<void>;
  close: () => Promise<void>;
}

interface UpdateDependencies {
  check: (proxy?: string, force?: boolean) => Promise<UpdateInfo>;
  package: (proxy?: string) => Promise<UpdatePackage | null>;
  now?: () => number;
}

export interface UpdateState {
  info: UpdateInfo | null;
  phase: UpdatePhase;
  checking: boolean;
  error: string | null;
  checkError: string | null;
  received: number;
  total: number;
  lastChecked: number;
  open: boolean;
  proxy?: string;
  show: () => void;
  hide: () => void;
  check: (proxy?: string, force?: boolean) => Promise<void>;
  download: () => Promise<void>;
  install: () => Promise<void>;
}

export function updateBusy(phase: UpdatePhase) {
  return phase === "checking" || phase === "downloading" || phase === "verifying" || phase === "installing";
}

export function downloadPercent(received: number, total: number): number | undefined {
  return total > 0 ? Math.min(100, Math.max(0, Math.floor(received / total * 100))) : undefined;
}

const errorText = (error: unknown) => error instanceof Error ? error.message : String(error);

/** Owns the native update resource independently of pages and dialogs. */
export function createUpdateManager(deps: UpdateDependencies) {
  let candidate: UpdatePackage | null = null;
  let operation: Promise<void> | undefined;
  let checkSequence = 0;
  let checkRequest: { proxy?: string; force: boolean; promise: Promise<void> } | undefined;
  const now = deps.now ?? Date.now;

  const store = createStore<UpdateState>((set, get) => ({
    info: null,
    phase: "idle",
    checking: false,
    error: null,
    checkError: null,
    received: 0,
    total: 0,
    lastChecked: 0,
    open: false,
    show: () => set({ open: true }),
    hide: () => set({ open: false }),
    check(proxy, force = false) {
      const phase = get().phase;
      if (operation || phase === "ready" || phase === "installed") return Promise.resolve();
      if (checkRequest && checkRequest.proxy === proxy && (checkRequest.force || !force)) return checkRequest.promise;
      const sequence = ++checkSequence;
      const promise = Promise.resolve().then(async () => {
        try {
          const info = await deps.check(proxy, force);
          if (sequence !== checkSequence) return;
          if (!info.ok) throw new Error(info.message || info.error || "检查更新失败，请检查网络和更新代理设置");
          set({ info, proxy, phase: "idle", error: null, lastChecked: now() });
        } catch (error) {
          if (sequence === checkSequence) set({ checkError: errorText(error), lastChecked: now() });
        } finally {
          if (sequence === checkSequence) {
            checkRequest = undefined;
            set({ checking: false });
          }
        }
      });
      checkRequest = { proxy, force, promise };
      // Subscribers run synchronously, so reserve the request before publishing it.
      set({ checking: true, checkError: null });
      return promise;
    },
    download() {
      if (operation) return operation;
      if (get().phase === "ready" || get().phase === "installed") return Promise.resolve();
      // An older version check must not replace metadata for a download in progress.
      ++checkSequence;
      checkRequest = undefined;
      const proxy = get().proxy;
      operation = Promise.resolve().then(async () => {
        try {
          const previousCandidate = candidate;
          candidate = null;
          await previousCandidate?.close().catch(() => {});
          const update = await deps.package(proxy);
          if (!update) throw new Error("发现新版本，但 GitHub Release 暂无可用的签名更新包");
          candidate = update;
          const previous = get().info;
          const sameVersion = previous?.latest?.replace(/^v/, "") === update.version.replace(/^v/, "");
          set({
            info: {
              ok: true, hasUpdate: true, current: update.currentVersion,
              latest: update.version, latestTag: "v" + update.version.replace(/^v/, ""),
              releaseName: sameVersion ? previous?.releaseName : undefined,
              notes: update.body || (sameVersion ? previous?.notes : ""),
              releaseUrl: sameVersion ? previous?.releaseUrl : undefined,
              publishedAt: sameVersion ? previous?.publishedAt : undefined,
            },
            phase: "downloading",
          });
          let acceptingEvents = true;
          try {
            await update.download(event => {
              if (!acceptingEvents || candidate !== update) return;
              if (event.event === "Started") {
                const length = event.data.contentLength;
                set({ total: typeof length === "number" && Number.isFinite(length) && length > 0 ? length : 0, received: 0 });
              } else if (event.event === "Progress") {
                const length = event.data.chunkLength;
                if (Number.isFinite(length) && length > 0) set(state => ({ received: state.received + length }));
              } else if (event.event === "Finished") {
                acceptingEvents = false;
                set({ phase: "verifying" });
              }
            }, { timeout: 30 * 60 * 1000 });
          } finally {
            // Native channels can still deliver queued events after their command settles.
            acceptingEvents = false;
          }
          // Finished precedes native signature verification. Only resolution means ready.
          set({ phase: "ready", error: null });
        } catch (error) {
          const failed = candidate;
          candidate = null;
          await failed?.close().catch(() => {});
          set({ phase: "error", error: errorText(error) });
        } finally {
          operation = undefined;
        }
      });
      set({ phase: "checking", error: null, checking: false, received: 0, total: 0 });
      return operation;
    },
    install() {
      if (operation) return operation;
      if (get().phase !== "ready" || !candidate) return Promise.resolve();
      const update = candidate;
      operation = Promise.resolve().then(async () => {
        try {
          await update.install();
          candidate = null;
          await update.close().catch(() => {});
          set({ phase: "installed" });
        } catch (error) {
          // Keep the verified package so installation can be retried without redownloading.
          set({ phase: "ready", error: errorText(error) });
        } finally {
          operation = undefined;
        }
      });
      set({ phase: "installing", error: null });
      return operation;
    },
  }));
  return store;
}
