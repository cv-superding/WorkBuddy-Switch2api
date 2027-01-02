import type { FreeTokenModel } from "./free-tokens";

// Classify the upstream model, independently of the channel serving it.
const families = [
  { id: "auto", label: "自动路由", match: /(?:^|[\s/])(?:kilo-auto|openrouter\/auto|openrouter\/free|auto(?:[\s/]|$))/i },
  { id: "deepseek", label: "DeepSeek", match: /deepseek/i },
  { id: "qwen", label: "Qwen", match: /qwen|qwq|qvq/i },
  { id: "glm", label: "GLM", match: /(?:^|[\s/_-])glm|z-ai\/|zai-org\//i },
  { id: "kimi", label: "Kimi", match: /kimi|moonshot/i },
  { id: "minimax", label: "MiniMax", match: /minimax/i },
  { id: "llama", label: "Llama", match: /llama/i },
  { id: "gemma", label: "Gemma", match: /gemma/i },
  { id: "gemini", label: "Gemini", match: /gemini/i },
  { id: "nvidia", label: "NVIDIA", match: /nemotron|nvidia\//i },
  { id: "mistral", label: "Mistral", match: /mistral|mixtral|devstral|magistral|ministral|codestral|pixtral/i },
  { id: "openai", label: "OpenAI", match: /gpt-|openai\/|(?:^|[\s/])o[134](?:[\s/-]|$)/i },
  { id: "liquid", label: "LiquidAI", match: /liquid|(?:^|[\s/])lfm[\d-]/i },
  { id: "stepfun", label: "StepFun", match: /stepfun|step-/i },
  { id: "xiaomi", label: "Xiaomi", match: /xiaomi|mimo/i },
  { id: "intellect", label: "Prime Intellect", match: /intellect/i },
] as const;

export type FreeTokenCategoryId = typeof families[number]["id"] | "other";
export interface FreeTokenCategory { id: FreeTokenCategoryId; label: string; count: number }

export function freeTokenModelCategory(model: FreeTokenModel): FreeTokenCategoryId {
  const upstream = model.upstreamId || model.id.slice(model.provider.length + 1);
  // Prefer the upstream identifier; names are a fallback for opaque model IDs.
  return families.find(family => family.match.test(upstream))?.id
    ?? families.find(family => family.match.test(model.name))?.id
    ?? "other";
}

export function freeTokenCategories(models: FreeTokenModel[]): FreeTokenCategory[] {
  const counts = new Map<FreeTokenCategoryId, number>();
  for (const model of models) {
    const category = freeTokenModelCategory(model);
    counts.set(category, (counts.get(category) ?? 0) + 1);
  }
  return [...families, { id: "other" as const, label: "其他模型" }]
    .filter(family => counts.has(family.id))
    .map(family => ({ id: family.id, label: family.label, count: counts.get(family.id)! }));
}
