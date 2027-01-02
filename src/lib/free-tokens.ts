import { invoke } from "@tauri-apps/api/core";
import { demoModeEnabled } from "./demo-mode";

export const FREE_TOKEN_PROVIDERS = [
  { id: "kilo", name: "Kilo", badge: "免 Key 免费模型", description: "动态读取 Kilo 官方免费池，只使用价格为零的模型。", url: "https://kilo.ai/docs/gateway", keyUrl: "https://app.kilo.ai", requiresKey: false },
  { id: "openrouter", name: "OpenRouter", badge: "云端零价模型", description: "汇聚多家云端模型，仅显示官方价格为零的模型。", url: "https://openrouter.ai/models?max_price=0", keyUrl: "https://openrouter.ai/settings/keys", requiresKey: true },
  { id: "groq", name: "Groq", badge: "免费额度", description: "使用你账号的免费开发者额度，请求速率以账号套餐为准。", url: "https://console.groq.com/docs/rate-limits", keyUrl: "https://console.groq.com/keys", requiresKey: true },
  { id: "cerebras", name: "Cerebras", badge: "免费额度", description: "接入 Cerebras 云端推理，额度与速率以账号套餐为准。", url: "https://inference-docs.cerebras.ai/support/rate-limits", keyUrl: "https://cloud.cerebras.ai/platform", requiresKey: true },
  { id: "nvidia", name: "NVIDIA NIM", badge: "免费试用", description: "NVIDIA 托管推理，试用额度与模型权限以账号为准。", url: "https://build.nvidia.com/", keyUrl: "https://build.nvidia.com/", requiresKey: true },
  { id: "mistral", name: "Mistral", badge: "免费套餐", description: "Mistral Experiment 套餐，额度与速率以账号为准。", url: "https://docs.mistral.ai/", keyUrl: "https://console.mistral.ai/api-keys", requiresKey: true },
] as const;
export type FreeProviderId = typeof FREE_TOKEN_PROVIDERS[number]["id"];
export interface FreeProviderSettings { id: FreeProviderId; enabled: boolean; baseUrl: string; hasApiKey: boolean; apiKey?: string }
export interface FreeTokenSettings { listen: string; apiKey: string; enabled: boolean; running: boolean; providers: FreeProviderSettings[] }
export interface FreeTokenModel { id: string; upstreamId: string; name: string; provider: FreeProviderId; contextLength?: number | null }
export interface FreeTokenCatalog { provider: FreeProviderId; models: FreeTokenModel[]; error: string | null }

export function freeTokenModelReady(model: FreeTokenModel, settings: FreeTokenSettings | null): boolean {
  const provider = settings?.providers.find(item => item.id === model.provider);
  return !!provider?.enabled && (model.provider === "kilo" || (provider.apiKey === undefined ? provider.hasApiKey : !!provider.apiKey.trim()));
}

export function toggleFreeTokenModels(selected: string[], visible: string[]): string[] {
  const next = new Set(selected);
  const remove = visible.length > 0 && visible.every(id => next.has(id));
  visible.forEach(id => remove ? next.delete(id) : next.add(id));
  return [...next];
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (demoModeEnabled) throw new Error("演示模式下不可操作");
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) throw new Error("请在桌面端使用无限 Token 云端聚合");
  return invoke<T>(command, args);
}
export const getFreeTokenSettings = () => call<FreeTokenSettings>("get_free_tokens_settings");
export const saveFreeTokenSettings = (settings: FreeTokenSettings) => call<FreeTokenSettings>("save_free_tokens_settings", { settings });
export const getFreeTokenModels = () => call<FreeTokenCatalog[]>("get_free_tokens_models");
export const startFreeTokens = () => call<FreeTokenSettings>("start_free_tokens");
export const stopFreeTokens = () => call<FreeTokenSettings>("stop_free_tokens");
export const testFreeTokenModel = (model: string) => call<{ ok: boolean; message: string }>("test_free_tokens_model", { model });

export function freeTokenBaseUrl(listen: string) { return "http://" + listen + "/v1"; }
