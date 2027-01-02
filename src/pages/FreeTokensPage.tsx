import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowRight, ArrowUpRight, Check, ChevronDown, Copy, Download, Eye, EyeOff, Infinity as InfinityIcon, Layers3, Loader2, Play, RefreshCw, Save, Search, Settings2, Square } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { FreeTokenAgentImport } from "@/components/free-token-agent-import";
import { InfiniteTokenUnlock } from "@/components/infinite-token-unlock";
import { t, useLang } from "@/lib/i18n";
import { asError } from "@/lib/api";
import { copyToClipboard } from "@/lib/clipboard";
import { openReleaseUrl } from "@/lib/update";
import { createInfiniteTokenAccess, type InfiniteTokenStar } from "@/lib/infinite-token-access";
import { freeTokenCategories, freeTokenModelCategory, type FreeTokenCategoryId } from "@/lib/free-token-categories";
import { FREE_TOKEN_PROVIDERS, freeTokenBaseUrl, freeTokenModelReady, toggleFreeTokenModels, getFreeTokenModels, getFreeTokenSettings, saveFreeTokenSettings, startFreeTokens, stopFreeTokens, testFreeTokenModel, type FreeTokenCatalog, type FreeTokenSettings, type FreeProviderId } from "@/lib/free-tokens";

const panel = "min-w-0 rounded-2xl border border-border bg-card";
const tones: Record<FreeProviderId, string> = { nvidia: "bg-lime-500/10 text-lime-700 dark:text-lime-300", mistral: "bg-orange-500/10 text-orange-700 dark:text-orange-300", kilo: "bg-lime-400/15 text-lime-700 dark:text-lime-300", openrouter: "bg-blue-500/10 text-blue-600 dark:text-blue-300", groq: "bg-orange-500/10 text-orange-600 dark:text-orange-300", cerebras: "bg-rose-500/10 text-rose-600 dark:text-rose-300" };

export default function FreeTokensPage() {
  useLang();
  const [star, setStar] = useState<InfiniteTokenStar | null>(null);
  const [checking, setChecking] = useState(true);
  const [settings, setSettings] = useState<FreeTokenSettings | null>(null);
  const [catalogs, setCatalogs] = useState<FreeTokenCatalog[]>([]);
  const [dirty, setDirty] = useState(false);
  const [busy, setBusy] = useState("");
  const [message, setMessage] = useState<{ text: string; error?: boolean } | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [connectionOpen, setConnectionOpen] = useState(false);
  const [picked, setPicked] = useState<string[]>([]);
  const [importOpen, setImportOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<FreeProviderId | "all">("all");
  const [category, setCategory] = useState<FreeTokenCategoryId | "all">("all");
  const [tab, setTab] = useState<"models" | "providers">("models");
  const [copied, setCopied] = useState("");
  const lifecycle = useRef(0);
  const pending = useRef(false);
  const access = useRef(false);
  const verifier = useRef<ReturnType<typeof createInfiniteTokenAccess> | null>(null);
  const unlocked = star === "starred";
  const allModels = catalogs.flatMap(item => item.models);
  const matchingModels = allModels.filter(model => (selected === "all" || model.provider === selected) && (model.id + model.name).toLowerCase().includes(query.trim().toLowerCase()));
  const categoryCounts = new Map(freeTokenCategories(matchingModels).map(item => [item.id, item.count]));
  const categories = freeTokenCategories(allModels);
  const activeCategory = categories.some(item => item.id === category) ? category : "all";
  const models = matchingModels.filter(model => activeCategory === "all" || freeTokenModelCategory(model) === activeCategory);

  useEffect(() => {
    const controller = createInfiniteTokenAccess({ invoke, onChange: status => {
      const alreadyUnlocked = access.current;
      access.current = status === "starred";
      setStar(status);
      // A background verification can stop the service while this view stays open.
      if (access.current && alreadyUnlocked) {
        const generation = lifecycle.current;
        void getFreeTokenSettings().then(config => {
          if (generation === lifecycle.current && access.current && !pending.current) {
            setSettings(current => current && ({ ...current, running: config.running, enabled: config.enabled }));
          }
        }).catch(() => {});
      }
    }, onChecking: setChecking });
    verifier.current = controller;
    void controller.check();
    const timer = window.setInterval(() => void controller.check(), 60_000);
    const focus = () => { void controller.check(); };
    window.addEventListener("focus", focus);
    return () => { controller.dispose(); verifier.current = null; access.current = false; window.clearInterval(timer); window.removeEventListener("focus", focus); };
  }, []);

  useEffect(() => {
    const generation = ++lifecycle.current;
    setSettings(null); setCatalogs([]); setPicked([]); setImportOpen(false); setDirty(false); pending.current = false; setMessage(null);
    if (!unlocked) { setBusy(""); return; }
    setBusy("loading"); pending.current = true;
    Promise.all([getFreeTokenSettings(), getFreeTokenModels()]).then(([config, list]) => {
      if (generation !== lifecycle.current || !access.current) return;
      setSettings(config); setCatalogs(list);
    }).catch(error => { if (generation === lifecycle.current && access.current) setMessage({ text: asError(error), error: true }); })
      .finally(() => { if (generation === lifecycle.current) { setBusy(""); pending.current = false; } });
    return () => { lifecycle.current++; };
  }, [unlocked]);

  async function run(name: string, task: () => Promise<void>) {
    if (pending.current || !access.current) return;
    const generation = lifecycle.current;
    pending.current = true; setBusy(name); setMessage(null);
    try { await task(); }
    catch (error) { if (generation === lifecycle.current && access.current) setMessage({ text: asError(error), error: true }); }
    finally { if (generation === lifecycle.current) { pending.current = false; setBusy(""); } }
  }
  function editProvider(id: FreeProviderId, field: "enabled" | "apiKey" | "baseUrl", value: boolean | string) {
    setSettings(current => current && ({ ...current, providers: current.providers.map(provider => provider.id === id ? { ...provider, [field]: field === "apiKey" && value === "" ? undefined : value } : provider) }));
    setDirty(true);
  }
  async function refreshModels() {
    const generation = lifecycle.current;
    const list = await getFreeTokenModels();
    if (generation === lifecycle.current && access.current) setCatalogs(list);
  }
  async function save(start: boolean) {
    if (!settings) return;
    const generation = lifecycle.current;
    let saved = await saveFreeTokenSettings(settings);
    if (generation !== lifecycle.current || !access.current) return;
    setSettings(saved); setDirty(false);
    if (start) {
      saved = await startFreeTokens();
      if (generation !== lifecycle.current || !access.current) return;
      setSettings(saved);
    }
    setMessage({ text: t(start ? "无限 Token 服务已启动" : "云端渠道已保存") });
    await refreshModels();
  }
  async function copy(value: string, name: string) {
    try { await copyToClipboard(value); setCopied(name); }
    catch (error) { setMessage({ text: asError(error), error: true }); }
  }
  function open(url: string) { void openReleaseUrl(url).catch(error => setMessage({ text: asError(error), error: true })); }
  const checkStar = () => verifier.current?.check() ?? Promise.resolve();
  const baseUrl = settings ? freeTokenBaseUrl(settings.listen) : "";
  function edit(field: "listen" | "apiKey", value: string) {
    setSettings(current => current && ({ ...current, [field]: value }));
    setDirty(true);
  }

  const readyModels = allModels.filter(model => freeTokenModelReady(model, settings));
  const readyIds = models.filter(model => freeTokenModelReady(model, settings)).map(model => model.id);
  const chosen = readyModels.filter(model => picked.includes(model.id));
  const visibleModels = [...models].sort((a, b) => Number(freeTokenModelReady(b, settings)) - Number(freeTokenModelReady(a, settings)) || a.name.localeCompare(b.name));

  return <div className="mx-auto w-full max-w-7xl space-y-5 p-5 sm:p-8">
    <header className="flex flex-wrap items-center justify-between gap-3">
      <div className="flex items-center gap-3"><div className="grid size-10 shrink-0 place-items-center rounded-xl bg-primary/8 text-primary"><InfinityIcon className="size-6" /></div><div><h1 className="text-xl font-semibold tracking-tight">{t("无限 Token")}</h1><p className="mt-0.5 text-xs text-muted-foreground">{t("发现免费云端模型，用一个 API 接入你的工具。")}</p></div></div>
      {unlocked && <Button variant="ghost" size="sm" disabled={!!busy || dirty || !settings} onClick={() => void run("refresh", refreshModels)}>{busy === "refresh" ? <Loader2 className="size-3.5 animate-spin" /> : <RefreshCw className="size-3.5" />}{t("刷新目录")}</Button>}
    </header>
    {message && <div role={message.error ? "alert" : "status"} className={"break-words rounded-xl border px-3 py-2 text-sm " + (message.error ? "border-destructive/25 bg-destructive/5 text-destructive" : "border-primary/20 bg-primary/5 text-primary")}>{message.text}</div>}
    {!unlocked ? <InfiniteTokenUnlock status={star} checking={checking} onCheck={checkStar} /> : <>
      <section aria-label={t("API 接入")} className={panel + " overflow-hidden"}>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-3 px-4 py-3">
          <div className="flex items-center gap-2 text-sm font-medium"><span className={"size-2 rounded-full " + (settings?.running ? "bg-emerald-500" : "bg-muted-foreground/40")} />{t("API 接入")}<span className="text-xs font-normal text-muted-foreground">{t(settings?.running ? "运行中" : "未启动")}</span></div>
          <div className="flex min-w-0 flex-1 items-center gap-1 rounded-lg bg-muted/60 px-2.5 py-1"><code className="min-w-0 flex-1 truncate text-xs">{baseUrl || "…"}</code><Button variant="ghost" size="icon" className="size-7 shrink-0" disabled={!settings} aria-label={t("复制 Base URL")} onClick={() => void copy(baseUrl, "url")}>{copied === "url" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}</Button></div>
          <Button variant="ghost" size="sm" className="h-8 gap-1.5 px-2 text-xs" disabled={!settings} onClick={() => void copy(settings?.apiKey ?? "", "key")}>{copied === "key" ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}{t("复制密钥")}</Button>
          <Button variant="ghost" size="icon" className="size-8" disabled={!settings} aria-label={t("连接设置")} aria-expanded={connectionOpen} onClick={() => setConnectionOpen(value => !value)}><Settings2 className="size-4" /></Button>
          <Button size="sm" className="h-8" disabled={!!busy || !settings} onClick={() => void run("service", async () => { if (settings?.running && !dirty) { const generation = lifecycle.current; const next = await stopFreeTokens(); if (generation === lifecycle.current && access.current) setSettings(next); } else await save(true); })}>{busy === "service" ? <Loader2 className="size-3.5 animate-spin" /> : settings?.running && !dirty ? <Square className="size-3" /> : <Play className="size-3" />}{t(settings?.running && !dirty ? "停止" : dirty ? "保存并启动" : "启动服务")}</Button>
        </div>
        {connectionOpen && <div className="grid gap-3 border-t border-border bg-muted/20 p-4 sm:grid-cols-2"><label className="space-y-1.5 text-xs"><span className="text-muted-foreground">{t("监听地址")}</span><Input className="h-9 font-mono text-xs" value={settings?.listen ?? ""} disabled={!!busy || !settings || settings.running} onChange={event => edit("listen", event.target.value)} /></label><label className="space-y-1.5 text-xs"><span className="text-muted-foreground">{t("本机访问密钥")}</span><div className="relative"><Input className="h-9 pr-9 font-mono text-xs" type={showKey ? "text" : "password"} value={settings?.apiKey ?? ""} disabled={!!busy || !settings} onChange={event => edit("apiKey", event.target.value)} autoComplete="new-password" /><button type="button" className="absolute right-2 top-2 text-muted-foreground" aria-label={t(showKey ? "隐藏密钥" : "显示密钥")} onClick={() => setShowKey(value => !value)}>{showKey ? <EyeOff className="size-4" /> : <Eye className="size-4" />}</button></div></label></div>}
      </section>
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border">
        <div role="tablist" aria-label={t("无限 Token")} className="flex gap-6">{([{ id: "models", label: "模型目录", icon: Layers3 }, { id: "providers", label: "渠道配置", icon: Settings2 }] as const).map(item => <button key={item.id} role="tab" id={"infinite-tab-" + item.id} aria-selected={tab === item.id} aria-controls={"infinite-panel-" + item.id} onClick={() => setTab(item.id)} className={"flex items-center gap-2 border-b-2 py-3 text-sm transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring " + (tab === item.id ? "border-primary font-medium" : "border-transparent text-muted-foreground hover:text-foreground")}><item.icon className="size-4" />{t(item.label)}{item.id === "providers" && dirty && <span className="size-1.5 rounded-full bg-amber-500" />}</button>)}</div>
        <p className="pb-2 text-xs text-muted-foreground sm:pb-0">{dirty ? <span className="text-amber-600">{t("有未保存的修改")}</span> : <>{t("已就绪")} <strong className="font-medium text-foreground">{readyModels.length}</strong><span className="mx-2 text-border">/</span>{t("目录")} {allModels.length}<span className="mx-2 text-border">·</span>{FREE_TOKEN_PROVIDERS.length} {t("个渠道")}</>}</p>
      </div>
      {tab === "models" ? <section role="tabpanel" id="infinite-panel-models" aria-labelledby="infinite-tab-models" className="space-y-3">
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-48 flex-1"><Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" /><Input className="h-9 pl-9 text-sm" value={query} onChange={event => setQuery(event.target.value)} placeholder={t("搜索模型名称或 ID")} aria-label={t("搜索模型名称或 ID")} /></div>
          <div className="relative"><select aria-label={t("按渠道筛选")} value={selected} onChange={event => setSelected(event.target.value as typeof selected)} className="h-9 appearance-none rounded-lg border border-input bg-background py-1 pl-3 pr-8 text-xs focus:outline-none focus:ring-2 focus:ring-ring"><option value="all">{t("全部渠道")}</option>{FREE_TOKEN_PROVIDERS.map(provider => <option key={provider.id} value={provider.id}>{provider.name} ({catalogs.find(catalog => catalog.provider === provider.id)?.models.length ?? 0})</option>)}</select><ChevronDown className="pointer-events-none absolute right-2.5 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground" /></div>
          <Button variant="outline" size="sm" className="h-9" disabled={!chosen.length || !!busy} onClick={() => setImportOpen(true)}><Download className="size-3.5" />{t("导入到 Agent")}{chosen.length > 0 && <span className="rounded bg-primary/10 px-1.5 text-xs text-primary">{chosen.length}</span>}</Button>
        </div>
        <div role="group" aria-label={t("模型分类")} className="flex flex-wrap items-center gap-1.5">
          {[{ id: "all" as const, label: "全部模型", count: matchingModels.length }, ...categories.map(item => ({ ...item, count: categoryCounts.get(item.id) ?? 0 }))].map(item => <button key={item.id} type="button" aria-pressed={activeCategory === item.id} onClick={() => setCategory(item.id)} className={"inline-flex h-9 items-center gap-2 rounded-lg border px-3 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring " + (activeCategory === item.id ? "border-primary bg-primary text-primary-foreground shadow-sm" : "border-border bg-card text-muted-foreground hover:border-primary/30 hover:bg-primary/5 hover:text-foreground")}>
            {t(item.label)}<span className={"rounded px-1.5 py-0.5 text-[10px] leading-none tabular-nums " + (activeCategory === item.id ? "bg-primary-foreground/15 text-primary-foreground" : "bg-muted text-muted-foreground")}>{item.count}</span>
          </button>)}
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2 px-1 text-xs text-muted-foreground"><label className="inline-flex items-center gap-2"><input type="checkbox" className="size-3.5 accent-primary" checked={readyIds.length > 0 && readyIds.every(id => picked.includes(id))} disabled={!readyIds.length || !!busy} onChange={() => setPicked(current => toggleFreeTokenModels(current, readyIds))} />{t("选择当前可用模型")}</label><span>{chosen.length ? <>{t("已选择")} {chosen.length}<button className="ml-3 text-primary hover:underline" onClick={() => setPicked([])}>{t("清空选择")}</button><span className="mx-2">·</span></> : null}{models.length} {t("个模型")}</span></div>
        {busy === "loading" ? <div className={panel + " flex items-center justify-center gap-2 p-12 text-sm text-muted-foreground"} role="status"><Loader2 className="size-4 animate-spin" />{t("正在加载云端模型…")}</div> : visibleModels.length ? <div className={panel + " divide-y divide-border/70 overflow-hidden"}>{visibleModels.map(model => {
          const ready = freeTokenModelReady(model, settings);
          const meta = FREE_TOKEN_PROVIDERS.find(provider => provider.id === model.provider)!;
          return <article key={model.id} className={"group flex items-center gap-3 px-4 py-3 transition-colors hover:bg-muted/30 " + (picked.includes(model.id) && ready ? "bg-primary/5" : "")}>
            <input type="checkbox" className="size-4 shrink-0 accent-primary" aria-label={t("选择模型") + " " + model.name} disabled={!ready || !!busy} checked={ready && picked.includes(model.id)} onChange={() => setPicked(current => toggleFreeTokenModels(current, [model.id]))} />
            <div className="min-w-0 flex-1"><h2 className="truncate text-sm font-medium" title={model.name}>{model.name}</h2><div className="mt-1 flex min-w-0 items-center gap-2"><code className="truncate text-[11px] text-muted-foreground" title={model.id}>{model.id}</code><button type="button" className="shrink-0 text-muted-foreground opacity-60 hover:text-primary group-hover:opacity-100 focus-visible:opacity-100" aria-label={t("复制模型 ID") + " " + model.name} onClick={() => void copy(model.id, model.id)}>{copied === model.id ? <Check className="size-3" /> : <Copy className="size-3" />}</button></div></div>
            <div className="hidden shrink-0 text-right sm:block"><span className={"inline-block rounded-md px-1.5 py-0.5 text-[10px] font-medium " + tones[model.provider]}>{meta.name}</span><p className="mt-1 text-[10px] text-muted-foreground">{model.contextLength ? Math.round(model.contextLength / 1024) + "K · " : ""}{t(model.provider === "kilo" || model.provider === "openrouter" ? "零价已核验" : meta.badge)}</p></div>
            {ready ? <Button size="sm" variant="ghost" className="h-8 shrink-0 px-2 text-xs" disabled={!!busy || dirty} onClick={() => void run(model.id, async () => { const generation = lifecycle.current; const result = await testFreeTokenModel(model.id); if (generation === lifecycle.current && access.current) setMessage({ text: result.message, error: !result.ok }); })}>{busy === model.id ? <Loader2 className="size-3.5 animate-spin" /> : <Play className="size-3" />}{t("测试")}</Button> : <Button size="sm" variant="ghost" className="h-8 shrink-0 px-2 text-xs text-muted-foreground" onClick={() => setTab("providers")}>{t("配置渠道")}<ArrowRight className="size-3" /></Button>}
          </article>;
        })}</div> : <div className={panel + " px-6 py-10 text-center text-sm text-muted-foreground"}>{t("没有匹配模型。请检查渠道配置、保存后刷新目录。")}</div>}
        {catalogs.filter(item => item.error && (selected === "all" || selected === item.provider)).map(item => {
          const provider = settings?.providers.find(value => value.id === item.provider);
          const meta = FREE_TOKEN_PROVIDERS.find(value => value.id === item.provider)!;
          const needsKey = meta.requiresKey && !provider?.hasApiKey && !provider?.apiKey?.trim();
          return <button key={item.provider} type="button" onClick={() => setTab("providers")} className="flex w-full items-center justify-between gap-3 rounded-lg border border-dashed border-border px-3 py-2 text-left text-xs text-muted-foreground hover:bg-muted/40"><span><strong className="font-medium text-foreground">{meta.name}</strong><span className="mx-2">·</span>{needsKey ? t("填写 Key 后加载更多模型") : item.error}</span><ArrowRight className="size-3 shrink-0" /></button>;
        })}
      </section> : <section role="tabpanel" id="infinite-panel-providers" aria-labelledby="infinite-tab-providers" className="space-y-3">
        <div className="flex items-center justify-between gap-3"><p className="text-xs text-muted-foreground">{t("API Key 仅保存在本机")}</p><Button size="sm" disabled={!!busy || !settings || !dirty} onClick={() => void run("save", () => save(false))}>{busy === "save" ? <Loader2 className="size-3.5 animate-spin" /> : <Save className="size-3.5" />}{t("保存渠道配置")}</Button></div>
        <div className="grid items-start gap-3 lg:grid-cols-2">{FREE_TOKEN_PROVIDERS.map(meta => { const provider = settings?.providers.find(item => item.id === meta.id); return <article key={meta.id} className={panel + " p-4"}>
          <div className="flex items-center justify-between gap-3"><h2 className="flex flex-wrap items-center gap-2 text-sm font-semibold"><span className={"grid size-7 place-items-center rounded-lg text-xs " + tones[meta.id]}>{meta.name.slice(0, 1)}</span>{meta.name}<span className="text-[10px] font-normal text-muted-foreground">{t(meta.badge)}</span></h2><Switch checked={provider?.enabled ?? false} disabled={!!busy || !provider} onCheckedChange={value => editProvider(meta.id, "enabled", value)} aria-label={t("启用渠道") + " " + meta.name} /></div>
          <p className="mb-3 mt-2 text-xs leading-5 text-muted-foreground">{t(meta.description)}</p>
          {meta.requiresKey && <Input aria-label={meta.name + " API Key"} className="h-9 text-xs" type="password" value={provider?.apiKey ?? ""} disabled={!!busy || !provider} autoComplete="new-password" placeholder={t(provider?.hasApiKey ? "已保存，留空保持原密钥" : "粘贴此渠道的 API Key")} onChange={event => editProvider(meta.id, "apiKey", event.target.value)} />}
          <button className="mt-3 inline-flex items-center gap-1 text-xs text-muted-foreground hover:text-primary" onClick={() => open(meta.keyUrl)}>{t("渠道官网 / 获取 Key")}<ArrowUpRight className="size-3" /></button>
        </article>; })}</div>
      </section>}
      {importOpen && <FreeTokenAgentImport open={importOpen} onOpenChange={setImportOpen} models={chosen} prepare={async () => { if (dirty || !settings?.running) await save(true); }} />}
    </>}
  </div>;
}
