import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";

import * as api from "@/lib/api";
import { useAccountsStore } from "@/stores/accounts";

/** Keep credits fresh while the main window is visible; pause when it is hidden. */
export const CREDIT_REFRESH_INTERVAL_MS = 30 * 60 * 1000;

function currentAccountIds(): string[] {
  return useAccountsStore.getState().accounts.map((account) => account.id);
}

function refreshOnShow() {
  const ids = currentAccountIds();
  if (ids.length === 0) return;
  const last = useAccountsStore.getState().lastCreditRefreshAt;
  if (last === 0) {
    void useAccountsStore.getState().ensureCredits(ids);
    return;
  }
  if (Date.now() - last >= CREDIT_REFRESH_INTERVAL_MS) {
    void useAccountsStore.getState().refreshCredits(ids, { silent: true });
  }
}

export function useCreditAutoRefresh() {
  const visibleRef = useRef(document.visibilityState !== "hidden");
  const timerRef = useRef<number | undefined>(undefined);

  useEffect(() => {
    function stopTimer() {
      if (timerRef.current !== undefined) {
        window.clearInterval(timerRef.current);
        timerRef.current = undefined;
      }
    }

    function startTimer() {
      stopTimer();
      if (!visibleRef.current) return;
      timerRef.current = window.setInterval(() => {
        if (!visibleRef.current) return;
        const ids = currentAccountIds();
        if (ids.length === 0) return;
        void useAccountsStore.getState().refreshCredits(ids, { silent: true });
      }, CREDIT_REFRESH_INTERVAL_MS);
    }

    function setVisible(next: boolean) {
      visibleRef.current = next;
      if (next) {
        refreshOnShow();
        startTimer();
      } else {
        stopTimer();
      }
    }

    visibleRef.current = document.visibilityState !== "hidden";
    if (visibleRef.current) {
      refreshOnShow();
      startTimer();
    }

    const onVisibility = () => {
      setVisible(document.visibilityState !== "hidden");
    };
    document.addEventListener("visibilitychange", onVisibility);

    // listen() 是异步的：组件可能在它 resolve 之前就卸载，此时必须立刻反注册，
    // 否则这个全局事件监听会随着每次挂载泄漏一份。
    let disposed = false;
    let unlisten: (() => void) | undefined;
    if (!api.isWebui()) {
      void listen<boolean>("main-window-visible", (event) => {
        if (!disposed) setVisible(event.payload);
      })
        .then((fn) => {
          if (disposed) fn();
          else unlisten = fn;
        })
        .catch(() => {
          // 事件系统不可用时退化为仅靠 visibilitychange。
        });
    }

    return () => {
      disposed = true;
      stopTimer();
      document.removeEventListener("visibilitychange", onVisibility);
      unlisten?.();
    };
  }, []);
}
