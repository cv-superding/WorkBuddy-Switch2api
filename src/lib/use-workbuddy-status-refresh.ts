import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import * as api from "@/lib/api";
import { useAccountsStore } from "@/stores/accounts";

export const WORKBUDDY_STATUS_REFRESH_INTERVAL_MS = 60 * 1000;

// The layout owns the only timer. Pages mounted between ticks also need an initial refresh.
const subscribers = new Set<(signal: AbortSignal) => void>();
let activeSignal: AbortSignal | undefined;

export function subscribeWorkbuddyRefresh(refresh: (signal: AbortSignal) => void) {
  subscribers.add(refresh);
  if (activeSignal) refresh(activeSignal);
  return () => { subscribers.delete(refresh); };
}

/** Refresh WorkBuddy status only while the main window is visible and focused. */
export function useWorkbuddyStatusRefresh() {
  useEffect(() => {
    let disposed = false;
    let controller: AbortController | undefined;
    let timer: number | undefined;
    let documentVisible = document.visibilityState !== "hidden";
    const webui = api.isWebui();
    // Tauri emits the startup visibility decision before the WebView may have
    // installed this listener. Keep desktop inactive until isVisible() supplies
    // the authoritative initial value; later transitions arrive via the event.
    let mainWindowVisible = webui;
    let windowFocused = document.hasFocus();
    let receivedVisibility = false;

    function stop() {
      if (!controller) return;
      activeSignal = undefined;
      controller.abort();
      controller = undefined;
      window.clearInterval(timer);
      timer = undefined;
    }

    function syncActiveState() {
      if (disposed) return;
      if (!documentVisible || !mainWindowVisible || !windowFocused) return stop();
      if (controller) return;
      controller = new AbortController();
      const { signal } = controller;
      activeSignal = signal;
      const refresh = () => {
        if (signal.aborted) return;
        void useAccountsStore.getState().refreshStatus(signal);
        for (const subscriber of subscribers) subscriber(signal);
      };
      timer = window.setInterval(refresh, WORKBUDDY_STATUS_REFRESH_INTERVAL_MS);
      refresh();
    }

    const onVisibilityChange = () => {
      documentVisible = document.visibilityState !== "hidden";
      syncActiveState();
    };
    const onFocus = () => {
      windowFocused = true;
      syncActiveState();
    };
    const onBlur = () => {
      windowFocused = false;
      syncActiveState();
    };

    document.addEventListener("visibilitychange", onVisibilityChange);
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    syncActiveState();

    let unlisten: (() => void) | undefined;
    if (!webui) {
      void (async () => {
        try {
          const fn = await listen<boolean>("main-window-visible", (event) => {
            if (disposed) return;
            receivedVisibility = true;
            mainWindowVisible = event.payload;
            syncActiveState();
          });
          if (disposed) {
            fn();
            return;
          }
          unlisten = fn;

          if (receivedVisibility) return;
          const visible = await getCurrentWindow().isVisible();
          // The async snapshot may predate a hide/show event received during the query.
          if (disposed || receivedVisibility) return;
          mainWindowVisible = visible;
          syncActiveState();
        } catch {
          if (!disposed && !receivedVisibility) {
            // With no native visibility information, keep following DOM visibility and focus.
            mainWindowVisible = true;
            syncActiveState();
          }
        }
      })();
    }

    return () => {
      disposed = true;
      stop();
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      unlisten?.();
    };
  }, []);
}
