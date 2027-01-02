import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Check, Download, Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { asError } from "@/lib/api";
import { t } from "@/lib/i18n";
import type { FreeTokenModel } from "@/lib/free-tokens";

const agents = [
  { id: "opencode", name: "OpenCode", hint: "opencode.json" },
  { id: "workbuddy", name: "WorkBuddy", hint: "models.json" },
  { id: "codebuddy", name: "CodeBuddy", hint: "models.json" },
  { id: "codebuddy-cli", name: "CodeBuddy CLI", hint: "models.json" },
] as const;
type Agent = typeof agents[number]["id"];
type Result = { path: string; backup: string | null };
const errors: Record<string, string> = {
  conflict: "该 Agent 中已有其他连接配置，请确认是否替换。",
  modelConflict: "该 Agent 中已有同名模型，请确认是否替换。",
  invalidConfig: "Agent 配置格式异常，请检查配置文件。",
  unsafePath: "Agent 配置路径异常，请检查目录设置。",
  configDirectory: "Agent 配置目录需要使用绝对路径。",
  busy: "配置正在由其他操作更新，请稍后重试。",
  readFailed: "无法读取 Agent 配置文件。",
  writeFailed: "无法写入 Agent 配置文件。",
};

export function FreeTokenAgentImport({ open, onOpenChange, models, prepare }: {
  open: boolean; onOpenChange: (open: boolean) => void; models: FreeTokenModel[]; prepare: () => Promise<void>;
}) {
  const [agent, setAgent] = useState<Agent>("opencode");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<Result | null>(null);
  const [error, setError] = useState("");
  const [conflict, setConflict] = useState(false);
  const [replace, setReplace] = useState(false);
  async function importModels() {
    if (busy || !models.length) return;
    setBusy(true); setError(""); setResult(null);
    try {
      await prepare();
      setResult(await invoke<Result>("import_free_token_models", { request: { agent, models: models.map(model => model.id), replaceExisting: replace } }));
      setConflict(false); setReplace(false);
    } catch (cause) {
      const code = asError(cause);
      setError(errors[code] ? t(errors[code]) : code);
      setConflict(code === "conflict" || code === "modelConflict");
    } finally { setBusy(false); }
  }
  return <Dialog open={open} onOpenChange={value => { if (!busy) { onOpenChange(value); setResult(null); setError(""); setConflict(false); setReplace(false); } }}>
    <DialogContent className="sm:max-w-xl">
      <DialogHeader><DialogTitle>{t("导入到 Agent")}</DialogTitle><DialogDescription>{t("将所选模型和本机连接写入 Agent，已有配置会自动备份。")}</DialogDescription></DialogHeader>
      <div className="grid grid-cols-2 gap-2" role="radiogroup" aria-label={t("选择 Agent")}>{agents.map(item => <button key={item.id} type="button" role="radio" aria-checked={agent === item.id} disabled={busy} onClick={() => { setAgent(item.id); setResult(null); setError(""); setConflict(false); setReplace(false); }} className={"rounded-xl border p-3 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring " + (agent === item.id ? "border-primary bg-primary/5" : "border-border hover:bg-accent")}><span className="flex items-center justify-between text-sm font-medium">{item.name}{agent === item.id && <Check className="size-4 text-primary" />}</span><span className="mt-1 block text-xs text-muted-foreground">{item.hint}</span></button>)}</div>
      <div className="rounded-xl border border-border"><p className="border-b border-border px-3 py-2 text-xs font-medium">{t("已选择")} {models.length} {t("个模型")}</p><ul className="max-h-36 space-y-1 overflow-auto p-3 text-xs text-muted-foreground">{models.map(model => <li key={model.id} className="break-all">{model.name}<span className="ml-2 opacity-70">{model.id}</span></li>)}</ul></div>
      {error && <p role="alert" className="break-words text-sm text-destructive">{error}</p>}
      {conflict && <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={replace} onChange={event => setReplace(event.target.checked)} className="size-4 accent-primary" />{t("替换所选模型已有的连接配置")}</label>}
      {result && <div role="status" className="space-y-1 rounded-xl bg-primary/5 p-3 text-xs"><p className="font-medium text-primary">{t("导入成功，请在 Agent 中刷新模型或重新打开窗口。")}</p><p className="break-all text-muted-foreground">{result.path}</p>{result.backup && <p className="break-all text-muted-foreground">{t("备份")} · {result.backup}</p>}</div>}
      <Button className="w-full" disabled={busy || !models.length || (conflict && !replace)} onClick={() => void importModels()}>{busy ? <Loader2 className="size-4 animate-spin" /> : <Download className="size-4" />}{busy ? t("正在导入…") : t("一键导入")}</Button>
    </DialogContent>
  </Dialog>;
}
