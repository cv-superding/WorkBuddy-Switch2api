import { useEffect, useRef, useState } from "react";
import { Check, Copy, Loader2, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import * as api from "@/lib/api";
import { t } from "@/lib/i18n";
import type { ProxyEndpoint, ProxyModelsEdition } from "@/lib/types";
import { cn } from "@/lib/utils";

type Agent = api.AgentImportRequest["agent"];
interface ImportFeedback {
  agent: Agent;
  model: string;
  revision?: string;
  credential: KeyIdentity;
  result?: api.AgentImportResult;
  error?: string;
  copied?: boolean;
  conflict?: boolean;
}
interface KeyIdentity {
  kind: "main" | "extra" | "none";
  value: string;
}
interface KeyOption {
  value: string;
  label: string;
  identity: KeyIdentity;
}

interface Props {
  edition: api.AgentImportRequest["edition"];
  endpoint: ProxyEndpoint;
  catalog?: ProxyModelsEdition;
  selected: string;
  setSelected: (model: string) => void;
  pending: boolean;
  setPending: (pending: boolean) => void;
  running: boolean;
  dirty: boolean;
  loading: boolean;
  refresh: () => void;
  configure: () => void;
}

const errors: Record<string, string> = {
  duplicateKey: "所选 Key 与其他 Key 重复，请先修改反代配置。",
  invalidConfig: "配置文件格式异常。请检查文件是否为标准 JSON 对象。",
  conflict: "同名提供商或模型已有其他配置，请先检查 OpenCode 配置文件。",
  changed: "配置已变更，请重新进入当前页面并确认所选 Key。",
  restricted: "这把 Key 无权使用该模型，请选择其他 Key。",
  invalidKey: "这把 Key 含有客户端无法处理的字符，请更换 Key。",
  address: "请使用本机回环地址或通配监听地址。",
  invalidModel: "请选择有效的模型 ID。",
  unsafePath: "配置路径异常，请检查目录和文件是否为符号链接。",
  configDirectory: "客户端配置目录使用了相对路径，请改为绝对路径后重启。",
  modelConflict: "该客户端已有同 ID 模型，配置与本次导入不兼容。确认后可备份并替换。",
};

function clientOrigin(listen: string) {
  try {
    const url = new URL('http://' + listen);
    if (url.hostname === '0.0.0.0') url.hostname = '127.0.0.1';
    if (url.hostname === '[::]') url.hostname = '[::1]';
    return url.origin;
  } catch { return ''; }
}

const selectStyle = "h-9 w-full min-w-0 truncate rounded-md border border-input bg-background px-2 text-sm focus-visible:ring-2 focus-visible:ring-ring/50";
function positiveTokenLimit(value?: number) {
  return value !== undefined && Number.isSafeInteger(value) && value > 0 ? value : undefined;
}
const agents: Record<Agent, { name: string; protocol: string }> = {
  opencode: { name: "OpenCode", protocol: "Chat Completions" },
  claude: { name: "Claude Code", protocol: "Anthropic Messages" },
  codebuddy: { name: "CodeBuddy IDE", protocol: "Chat Completions" },
  "codebuddy-cli": { name: "CodeBuddy CLI", protocol: "Chat Completions" },
  workbuddy: { name: "WorkBuddy", protocol: "Chat Completions" },
};

export function AgentImport({
  edition, endpoint, catalog, selected, setSelected, pending, setPending,
  running, dirty, loading, refresh, configure,
}: Props) {
  const alternatives: KeyOption[] = (endpoint.api_keys ?? []).flatMap((key, index) => key.key.trim()
    ? [{ value: String(index), label: key.note?.trim() || t("额外 Key {n}", { n: index + 1 }), identity: { kind: "extra" as const, value: key.key } }] : []);
  const keys: KeyOption[] = endpoint.api_key.trim()
    ? [{ value: "main", label: t("主 Key"), identity: { kind: "main", value: endpoint.api_key } }, ...alternatives]
    : alternatives;
  const requiresKey = keys.length > 0;
  if (!requiresKey) keys.push({ value: "none", label: t("不鉴权"), identity: { kind: "none", value: "" } });
  const [agent, setAgent] = useState<Agent>("opencode");
  // Match a selected credential by identity after saved rows move or disappear.
  const [keyChoice, setKeyChoice] = useState<KeyIdentity>(() => keys[0].identity);
  const [feedback, setFeedback] = useState<ImportFeedback | null>(null);
  const writing = useRef(false);
  const desktop = api.isDesktop() && !api.isDemoMode();
  // A routed catalog already includes the allowed aliases and extra models.
  // Reconstructing it locally could reintroduce paid or cloud-only entries.
  const models = endpoint.model_routing ? (catalog?.models ?? []) : Array.from(new Set([
    ...(catalog?.models ?? []),
    ...(endpoint.extra_models ?? []), ...Object.keys(endpoint.aliases ?? {}),
  ]));
  // Remember the first usable default just like an explicit choice across refreshes.
  const model = selected || (!loading && models[0]) || "";
  useEffect(() => {
    if (!selected && model) setSelected(model);
  }, [selected, model, setSelected]);
  const validModel = !!model && models.includes(model);
  const { result, error, copied, conflict } = validModel && feedback?.agent === agent
    && feedback.model === model && feedback.revision === endpoint.importRevision
    && feedback.credential.kind === keyChoice.kind && feedback.credential.value === keyChoice.value ? feedback : {};
  const chosen = keys.find(key => key.identity.kind === keyChoice.kind && key.identity.value === keyChoice.value);
  const choice = chosen?.value ?? "";
  const keyIndex = choice && choice !== "main" && choice !== "none" ? Number(choice) : null;
  const claude = agent === "claude";
  const customModels = agent === "codebuddy" || agent === "codebuddy-cli" || agent === "workbuddy";
  const profile = '.wb-switch/agents/claude-' + edition + '.json';
  const command = 'claude --settings "$HOME/' + profile + '"';
  const destination = agent === "codebuddy" || agent === "codebuddy-cli" ? "~/.codebuddy/models.json"
    : agent === "workbuddy" ? (edition === "international" ? "~/.workbuddy-ai/models.json" : "~/.workbuddy/models.json")
    : claude ? '~/' + profile : t("OpenCode 配置目录下的 opencode.json");
  const disabled = !desktop || dirty || !running || !validModel || !chosen || loading || pending || !endpoint.importRevision;

  function clearFeedback() {
    setFeedback(null);
  }

  // The catalog can change the selection without firing the form's change event.
  useEffect(() => {
    if (feedback && (feedback.model !== model || !validModel || feedback.revision !== endpoint.importRevision)) setFeedback(null);
  }, [feedback, model, validModel, endpoint.importRevision]);

  async function write(replaceExisting = false) {
    if (disabled || writing.current || !endpoint.importRevision) return;
    if (replaceExisting && (!customModels || !conflict)) return;
    writing.current = true;
    setPending(true);
    clearFeedback();
    try {
      const request: api.AgentImportRequest = { agent, model, edition, listen: endpoint.listen, keyIndex, revision: endpoint.importRevision };
      if (customModels) {
        const meta = catalog?.modelsMeta?.[model];
        if (meta) request.capabilities = {
          contextLength: positiveTokenLimit(meta.context_length), maxOutputTokens: positiveTokenLimit(meta.max_output_tokens),
          supportsToolCall: meta.supports_tool_call, supportsImages: meta.supports_images, supportsReasoning: meta.supports_reasoning,
        };
        if (replaceExisting) request.replaceExisting = true;
      }
      const saved = await api.importAgentModel(request);
      setFeedback({ agent, model, credential: keyChoice, revision: endpoint.importRevision, result: saved });
    } catch (e) {
      const code = api.asError(e);
      const message = Object.prototype.hasOwnProperty.call(errors, code)
        ? errors[code]
        : "写入失败，请检查配置目录的权限和可用空间。";
      setFeedback({ agent, model, credential: keyChoice, revision: endpoint.importRevision, error: message, conflict: code === "modelConflict" });
    } finally {
      writing.current = false;
      setPending(false);
    }
  }

  async function copyCommand() {
    if (!result) return;
    let success = false;
    try {
      await navigator.clipboard.writeText(command);
      success = true;
    } catch {
      // Clipboard access can be denied by the desktop webview.
    }
    // A late clipboard response belongs only to the import that initiated it.
    setFeedback(current => current?.result === result
      ? { ...current, copied: success, error: success ? undefined : "复制失败" }
      : current);
  }

  return (
    <Card className="min-w-0 rounded-xl shadow-none">
      <CardContent className="space-y-4 p-4 sm:p-5">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-sm font-semibold">{t("导入到 Agent")}</h2>
          <Button variant="ghost" size="sm" disabled={loading || pending} onClick={() => { clearFeedback(); refresh(); }}>
            <RefreshCw className={cn("size-3.5", loading && "animate-spin")} />{t("刷新模型")}
          </Button>
        </div>
        <div className="grid grid-cols-2 gap-2 xl:grid-cols-3" role="group" aria-label={t("选择 Agent")}>
          {(Object.keys(agents) as Agent[]).map((item) => (
            <button key={item} type="button" disabled={pending} aria-pressed={agent === item}
              onClick={() => { setAgent(item); clearFeedback(); }}
              className={cn("ui-press min-w-0 cursor-pointer rounded-lg border px-3 py-2.5 text-left focus-visible:ring-2 focus-visible:ring-ring/50",
                agent === item ? "border-primary/60 bg-primary/5" : "border-border hover:bg-muted/60")}>
              <span className="flex items-center justify-between gap-1 text-sm font-medium">
                {agents[item].name}
                {item === agent && <Check className="size-3.5 shrink-0 text-primary" />}
              </span>
              <span className="mt-0.5 block text-xs text-muted-foreground">{agents[item].protocol}</span>
            </button>
          ))}
        </div>
        <div className="grid gap-3 sm:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
          <label className="min-w-0 space-y-1.5 text-xs font-medium">
            <span className="block">{t("模型 ID")}</span>
            <select aria-label={t("模型 ID")} value={validModel ? model : ""} className={selectStyle} disabled={loading || pending || !models.length}
              onChange={e => { setSelected(e.target.value); clearFeedback(); }}>
              {!validModel && <option value="" disabled>{loading ? t("加载中…") : models.length ? t("请重新选择模型") : t("没有拉到任何模型。")}</option>}
              {models.map(id => <option key={id} value={id}>{id}</option>)}
            </select>
          </label>
          <label className="min-w-0 space-y-1.5 text-xs font-medium">
            <span className="block">API Key</span>
            <select aria-label="API Key" value={choice} className={selectStyle} disabled={pending}
              onChange={e => {
                const key = keys.find(item => item.value === e.target.value);
                if (key) setKeyChoice(key.identity);
                clearFeedback();
              }}>
              {!chosen && <option value="" disabled>{t("请选择")}</option>}
              {keys.map(k => <option key={k.value} value={k.value}>{k.label}</option>)}
            </select>
          </label>
        </div>
        <div className="space-y-1.5 rounded-lg bg-muted/50 px-3 py-2.5 text-xs leading-5">
          <code className="block break-all">{clientOrigin(endpoint.listen)}{claude ? "" : customModels ? "/v1/chat/completions" : "/v1"}</code>
          <div className="break-all text-muted-foreground">
            {(agent === "codebuddy-cli" || agent === "workbuddy") && <>{t("默认路径")} · </>}{destination}
          </div>
          <p>{claude ? t("使用独立启动配置，每个版本保存一个模型。") : t("添加到模型列表，保留当前默认模型。")}</p>
          {agent === "codebuddy" && <p>{t("CodeBuddy IDE 和 CLI 共用此配置。项目级 models.json 可以覆盖用户级配置。")}</p>}
          {agent === "codebuddy-cli" && <p>{t("优先使用 CODEBUDDY_CONFIG_DIR。项目级 models.json 可以覆盖用户级配置。")}</p>}
          {agent === "workbuddy" && <p>{t("导入到当前入口对应的 WorkBuddy 版本。已设置的客户端配置目录优先。项目级 models.json 可以覆盖用户级配置。")}</p>}
        </div>
        {catalog?.modelsMeta?.[model]?.supports_tool_call === false && <p className="text-xs text-amber-600">{t("该模型仅适合对话，Agent 工具调用可能失败。")}</p>}
        {!desktop ? <p className="text-xs text-muted-foreground">{t("请在桌面版导入 Agent 配置。")}</p> : dirty || !running ? (
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            {t("请先启用并保存当前反代入口。")}
            <Button size="sm" variant="outline" onClick={configure}>{t("前往配置")}</Button>
          </div>
        ) : (
          <div className="flex flex-wrap items-center justify-between gap-3">
            <p className="min-w-0 flex-1 basis-52 text-xs leading-5 text-muted-foreground">
              {requiresKey ? t("所选 Key 将以明文保存到本机。修改已有文件前会自动备份。") : t("修改已有文件前会自动备份。")}
            </p>
            <Button size="sm" disabled={disabled} onClick={() => write()}>
              {pending && <Loader2 className="size-3.5 animate-spin" />}{t("一键导入")}
            </Button>
          </div>
        )}
        {error && <p role="alert" className="text-xs text-destructive">{t(error)}</p>}
        {customModels && conflict && <Button size="sm" variant="outline" disabled={disabled} onClick={() => write(true)}>
          {t("备份并替换同 ID 模型")}
        </Button>}
        {result && <div role="status" className="space-y-1.5 break-all rounded-lg border border-emerald-500/25 bg-emerald-500/5 p-3 text-xs leading-5">
          <p className="font-medium">{t("已导入 {model}", { model })}</p>
          <p>{result.path}</p>
          {result.backup && <p>{t("备份文件")} · {result.backup}</p>}
          {claude ? <>
            <p>{t("在 PowerShell 或终端运行以下命令启动 Claude Code。")}</p>
            <div className="flex flex-wrap items-center gap-2">
              <code className="min-w-0 flex-1 basis-40 select-all">{command}</code>
              <Button size="sm" variant="outline" onClick={copyCommand}>
                <Copy className="size-3.5" />{copied ? t("已复制") : t("复制启动命令")}
              </Button>
            </div>
          </> : <p>{customModels
            ? t("在客户端的模型列表中选择导入的模型。若列表未更新，请重启客户端。")
            : t("重启 OpenCode，输入 /models 并在 WorkBuddy 下选择该模型。")}</p>}
        </div>}
      </CardContent>
    </Card>
  );
}
