import { useStore } from "zustand";
import * as api from "@/lib/api";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";
import { createUpdateManager } from "@/lib/update-manager";
import { resolveUpdateProxy } from "@/lib/update";
import { UPDATE_CHECKED_KEY } from "@/lib/update-schedule";

export const updateStore = createUpdateManager({
  async check(proxy, force) {
    const info = await api.checkUpdate(proxy, force);
    if (info.ok) {
      try { localStorage.setItem(UPDATE_CHECKED_KEY, String(Date.now())); } catch { /* Session checks still work. */ }
    }
    return info;
  },
  async package(proxy) {
    if (!api.isDesktop() || demoModeEnabled) throw new Error(t("浏览器 webui 模式不能直接安装桌面更新包"));
    const configured = proxy === undefined ? (await api.getGithubConfig()).proxy : undefined;
    const { check } = await import("@tauri-apps/plugin-updater");
    return check({ proxy: resolveUpdateProxy(proxy, configured), timeout: 20_000 });
  },
});

export function useUpdate() { return useStore(updateStore); }
