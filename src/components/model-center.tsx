import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { t } from "@/lib/i18n";
import type { ModelRouting, ProxyModelsEdition } from "@/lib/types";

const defaults: ModelRouting = { mode: "cloud", free_only: false, ollama: false, lmstudio: false, local_model: "" };
const modes = { cloud: "仅云端", local: "纯本地", smart: "智能路由" } as const;
const providers = { ollama: "Ollama · 11434", lmstudio: "LM Studio · 1234" } as const;

interface Props {
  routing?: ModelRouting;
  catalog?: ProxyModelsEdition;
  busy: boolean;
  loading: boolean;
  dirty: boolean;
  failed: boolean;
  onChange: (routing: ModelRouting) => void;
  onBrowse: () => void;
}

export function ModelCenter({ routing, catalog, busy, loading, dirty, failed, onChange, onBrowse }: Props) {
  const route = { ...defaults, ...routing };
  const localIds = (catalog?.models ?? []).filter(id => {
    const meta = catalog?.modelsMeta?.[id];
    return meta?.local && !meta.alias_of && ((route.ollama && id.startsWith("ollama/")) || (route.lmstudio && id.startsWith("lmstudio/")));
  });
  function update(patch: Partial<ModelRouting>) {
    const next = { ...route, ...patch };
    if ((!next.ollama && next.local_model.startsWith("ollama/")) ||
        (!next.lmstudio && next.local_model.startsWith("lmstudio/"))) next.local_model = "";
    onChange(next);
  }
  return (
    <section className="mx-4 space-y-3 border-b border-border/50 py-4 sm:mx-5" aria-label={t("模型中心")}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">{t("模型中心")}</h2>
        <Button size="sm" variant="outline" disabled={busy || loading || dirty} onClick={onBrowse}>
          {loading ? t("加载中…") : t("浏览模型")}
        </Button>
      </div>
      <div role="group" aria-label={t("路由模式")} className="grid grid-cols-3 gap-1 rounded-lg bg-muted p-1">
        {(Object.keys(modes) as ModelRouting["mode"][]).map(mode => (
          <button key={mode} type="button" disabled={busy} aria-pressed={mode === route.mode}
            className="min-h-8 rounded-md px-1 py-1 text-xs font-medium text-muted-foreground outline-offset-2 aria-pressed:bg-background aria-pressed:text-foreground aria-pressed:shadow-sm disabled:opacity-60"
            onClick={() => update({ mode })}>{t(modes[mode])}</button>
        ))}
      </div>
      {route.mode !== "cloud" && <>
        <p className="text-xs leading-5 text-muted-foreground">
          {route.mode === "local" ? t("仅向本机服务发送请求。需要离线运行时，请在服务中选择离线模型。") :
            t("自动选模优先使用本机模型。没有匹配项时，请求可能发送到云端。")}
        </p>
        <div className="grid gap-2 sm:grid-cols-2">
          {(Object.keys(providers) as (keyof typeof providers)[]).map(provider => (
            <label key={provider} className="flex items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs">
              {providers[provider]}
              <Switch checked={route[provider]} disabled={busy} aria-label={providers[provider]}
                onCheckedChange={checked => update({ [provider]: checked })} />
            </label>
          ))}
        </div>
        {route.mode === "local" && !route.ollama && !route.lmstudio &&
          <p role="alert" className="text-xs text-destructive">{t("纯本地模式请至少启用一项本机服务")}</p>}
        {(route.ollama || route.lmstudio) && <label className="block space-y-1 text-xs">
          <span>{t("首选本地模型")}</span>
          <select className="h-9 w-full min-w-0 truncate rounded-md border border-input bg-background px-2" disabled={busy}
            value={route.local_model} onChange={event => update({ local_model: event.target.value })}>
            <option value="">{t("自动选择")}</option>
            {route.local_model && !localIds.includes(route.local_model) && <option value={route.local_model}>{route.local_model} · {t("待确认")}</option>}
            {localIds.map(id => <option key={id} value={id}>{id}</option>)}
          </select>
        </label>}
      </>}
      {route.mode !== "local" && <label className="flex items-center justify-between gap-3 text-[13px]">
        <span>{t("云端仅用零价模型")}<span className="mt-1 block text-xs leading-5 text-muted-foreground">{t("发送前核对当前账号的基础倍率。价格未知或高于零时停止发送。")}</span></span>
        <Switch disabled={busy} checked={route.free_only} aria-label={t("云端仅用零价模型")}
          onCheckedChange={free_only => update({ free_only })} />
      </label>}
      {dirty ? <p role="status" className="text-xs text-muted-foreground">{t("保存后刷新目录，再选择首选模型。")}</p> :
        failed && <p role="alert" className="text-xs text-destructive">{catalog?.error || t("获取模型失败，请刷新模型。")}</p>}
    </section>
  );
}
