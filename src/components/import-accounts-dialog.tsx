import { t } from "@/lib/i18n";
import { useEffect, useRef, useState } from "react";
import { FileUp, Loader2 } from "lucide-react";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import * as api from "@/lib/api";
import type { ImportPreviewAccount } from "@/lib/types";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 导入完成后回调（参数为导入结果计数）。 */
  onImported?: (result: { imported: number; skipped: number; overwritten: number }) => void;
}

/** 导入预览账号展示名（脱敏展示：昵称/邮箱/uid）。 */
function previewLabel(a: ImportPreviewAccount): string {
  return a.nickname || a.email || a.uid || t("第 {p0} 项", { p0: (a.index + 1) });
}

/** 导入账号弹框：选 JSON 文件 → 后端解析预览 → 勾选账号 → 导入合并。 */
export function ImportAccountsDialog({ open, onOpenChange, onImported }: Props) {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [fileName, setFileName] = useState("");
  const [fileText, setFileText] = useState("");
  const [preview, setPreview] = useState<ImportPreviewAccount[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [parsing, setParsing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const epoch = useRef(0);
  const busyRef = useRef(false);
  const readerRef = useRef<FileReader | null>(null);
  // The approved payload belongs to exactly one preview, never to a pending read.
  const parsedRef = useRef<{ epoch: number; text: string } | null>(null);

  function invalidate() {
    epoch.current++;
    parsedRef.current = null;
    readerRef.current?.abort();
    readerRef.current = null;
  }

  useEffect(() => {
    invalidate();
    setFileName("");
    setFileText("");
    setPreview([]);
    setSelected(new Set());
    setParsing(false);
    setError("");
    return invalidate;
  }, [open]);

  function changeOpen(next: boolean) {
    if (busyRef.current) return;
    if (!next) invalidate();
    onOpenChange(next);
  }

  function chooseFile() {
    if (!busyRef.current) fileInputRef.current?.click();
  }

  function onFileChange(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file || !open || busyRef.current) return;
    invalidate();
    const version = epoch.current;
    const current = () => version === epoch.current;
    setFileName(file.name);
    setFileText("");
    setPreview([]);
    setSelected(new Set());
    setParsing(true);
    setError("");
    const reader = new FileReader();
    readerRef.current = reader;
    reader.onerror = () => {
      if (!current()) return;
      setError(api.asError(reader.error ?? new Error(t("读取文件失败"))));
      setParsing(false);
    };
    reader.onload = () => {
      if (!current()) return;
      const text = String(reader.result ?? "");
      api.previewImportAccounts(text)
        .then((res) => {
          if (!current()) return;
          parsedRef.current = { epoch: version, text };
          setFileText(text);
          setPreview(res.accounts);
          setSelected(new Set(res.accounts.map((a) => a.index)));
        })
        .catch((err) => {
          if (current()) setError(api.asError(err));
        })
        .finally(() => { if (current()) setParsing(false); });
    };
    reader.readAsText(file);
  }

  const allSelected = preview.length > 0 && selected.size === preview.length;

  function toggleAll() {
    if (busyRef.current) return;
    setSelected(allSelected ? new Set() : new Set(preview.map((a) => a.index)));
  }

  function toggle(index: number) {
    if (busyRef.current) return;
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(index)) next.delete(index);
      else next.add(index);
      return next;
    });
  }

  async function doImport() {
    const parsed = parsedRef.current;
    if (busyRef.current || parsing || !parsed || parsed.epoch !== epoch.current || parsed.text !== fileText || selected.size === 0) return;
    const version = epoch.current;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      const res = await api.importAccounts(parsed.text, [...selected]);
      if (version !== epoch.current) return;
      onImported?.(res);
      invalidate();
      onOpenChange(false);
    } catch (e) {
      if (version === epoch.current) setError(api.asError(e));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={changeOpen}>
      <DialogContent className="min-w-0 overflow-x-hidden">
        <DialogHeader>
          <DialogTitle>{t("导入账号")}</DialogTitle>
          <DialogDescription>{t("选择 JSON 文件，勾选要导入的账号。")}</DialogDescription>
        </DialogHeader>

        <input
          ref={fileInputRef}
          type="file"
          accept=".json,application/json"
          className="hidden"
          onChange={onFileChange}
          disabled={busy}
        />

        <div className="flex items-center gap-2">
          <Button variant="outline" onClick={chooseFile} disabled={busy}>
            <FileUp />
            {t("选择文件")}
          </Button>
          {fileName && <span className="truncate text-xs text-muted-foreground">{fileName}</span>}
        </div>

        {parsing && (
          <div className="flex items-center gap-2 py-4 text-sm text-muted-foreground">
            <Loader2 className="animate-spin" /> {t("正在解析…")}
          </div>
        )}

        {!parsing && preview.length > 0 && (
          <>
            <div className="flex items-center justify-between text-sm">
              <span className="text-muted-foreground">
                共 {preview.length} 个账号，已选 {selected.size} 个
              </span>
              <button type="button" className="text-primary hover:underline" onClick={toggleAll} disabled={busy}>
                {allSelected ? t("取消全选") : t("全选")}
              </button>
            </div>
            <div className="max-h-56 space-y-1 overflow-y-auto pr-1">
              {preview.map((a) => (
                <label
                  key={a.index}
                  className="flex cursor-pointer items-center gap-3 rounded-md border px-3 py-2 hover:bg-accent/50"
                >
                  <input
                    type="checkbox"
                    className="size-4 accent-primary"
                    checked={selected.has(a.index)}
                    disabled={busy}
                    onChange={() => toggle(a.index)}
                  />
                  <span className="min-w-0 flex-1 truncate text-sm">{previewLabel(a)}</span>
                  {!a.hasToken && <Badge variant="outline">{t("缺少 token")}</Badge>}
                  {a.hasToken && a.encrypted && (
                    <Badge variant="secondary" title={t("加密凭据：可以切换账号，但刷新/签到/积分需要明文 token")}>
                      {t("加密凭据")}
                    </Badge>
                  )}
                </label>
              ))}
            </div>
          </>
        )}

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <DialogFooter>
          <Button variant="outline" onClick={() => changeOpen(false)} disabled={busy}>
            {t("取消")}
          </Button>
          <Button onClick={doImport} disabled={busy || parsing || selected.size === 0}>
            {busy ? t("导入中…") : t("导入勾选账号")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
