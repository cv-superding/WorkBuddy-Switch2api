import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { demoModeEnabled } from "@/lib/demo-mode";
import { getLang } from "@/lib/i18n";
import { formatTokens as formatTokenCount } from "@/lib/agent-usage";
import type { AgentSource } from "@/lib/agent-usage";
export { todayTokens, todayUsage, usageLabel, usageTime, type AgentSource, type DailyUsage } from "@/lib/agent-usage";
export const formatTokens = (value: number | null | undefined) => formatTokenCount(value, getLang());

export type AgentEvent = { id: string; source: string; kind: "complete" | "reply" | "error" | "cancelled"; at: number; tokens: number | null; scope: string };
export type WatchPreferences = { enabled: boolean; bubbles: boolean; notifications: boolean };
export type WatchState = { prefs: WatchPreferences; snapshot: { checkedAt: number; usageUpdatedAt: number; usageDate: string; sources: AgentSource[]; recent: AgentEvent[]; scanErrors: number }; error: string | null };
export const agentNames: Record<string, string> = { workbuddy: "WorkBuddy 国内版", "workbuddy-ai": "WorkBuddy 国际版", "codebuddy-cli": "CodeBuddy CLI", "codebuddy-ide": "CodeBuddy IDE" };
export const eventLabels = { complete: "任务完成", reply: "已回复", error: "任务出错", cancelled: "已取消" };
export const useAgentWatch = create<WatchState & { loading: boolean; saving: boolean; latest: AgentEvent | null }>(() => ({
  prefs: { enabled: true, bubbles: true, notifications: false },
  snapshot: { checkedAt: 0, usageUpdatedAt: 0, usageDate: "", sources: [], recent: [], scanErrors: 0 }, error: null,
  loading: true, saving: false, latest: null,
}));

/** Native monitoring outlives this subscription and the main WebView. */
export function watchAgents() {
  if (demoModeEnabled) { useAgentWatch.setState({ loading: false }); return () => {}; }
  let live = true;
  let updated = false;
  const stops: (() => void)[] = [];
  const subscribe = async <T,>(event: string, receive: (payload: T) => void) => {
    const stop = await listen<T>(event, ({ payload }) => { if (live) receive(payload); });
    if (live) stops.push(stop); else stop();
  };
  const listeners = Promise.all([
    subscribe<WatchState>("agent-watch-updated", payload => {
      if (live) { updated = true; useAgentWatch.setState({ ...payload, loading: false }); }
    }),
    subscribe<AgentEvent>("agent-task-finished", payload => {
      if (live) useAgentWatch.setState({ latest: payload });
    }),
  ]);
  void listeners.then(async () => {
    if (!live) return;
    const state = await invoke<WatchState>("get_agent_watch");
    if (live && !updated && state?.snapshot) useAgentWatch.setState({ ...state, loading: false });
  }).catch(() => {
    if (live) useAgentWatch.setState({ loading: false, error: "任务监听暂不可用" });
    live = false;
    stops.splice(0).forEach(stop => stop());
  });
  return () => { live = false; stops.splice(0).forEach(stop => stop()); };
}

export async function saveWatchPreferences(change: Partial<WatchPreferences>) {
  if (useAgentWatch.getState().saving) return false;
  useAgentWatch.setState({ saving: true });
  try {
    const prefs = { ...useAgentWatch.getState().prefs, ...change };
    const result = await invoke<WatchState>("save_agent_watch", { prefs });
    useAgentWatch.setState({ ...result, saving: false });
    return true;
  } catch {
    useAgentWatch.setState({ saving: false, error: "无法保存任务提醒设置" });
    return false;
  }
}
