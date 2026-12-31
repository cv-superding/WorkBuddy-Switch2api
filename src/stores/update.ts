import { useStore } from "zustand";
import * as api from "@/lib/api";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";
import { createUpdateManager } from "@/lib/update-manager";
import { resolveUpdateProxy } from "@/lib/update";

export const updateStore = createUpdateManager({
  check: api.checkUpdate,
  async package(proxy) {
    if (!api.isDesktop() || demoModeEnabled) throw new Error(t("浏览器 webui 模式不能直接安装桌面更新包"));
    const configured = proxy === undefined ? (await api.getGithubConfig()).proxy : undefined;
    const { check } = await import("@tauri-apps/plugin-updater");
    return check({ proxy: resolveUpdateProxy(proxy, configured), timeout: 20_000 });
  },
});

export function useUpdate() { return useStore(updateStore); }
