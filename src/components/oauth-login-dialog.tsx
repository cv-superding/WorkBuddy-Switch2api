import { t } from "@/lib/i18n";
import { useEffect, useRef, useState } from "react";
import { ExternalLink } from "lucide-react";

import { Alert, AlertDescription } from "@/components/ui/alert";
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
import { displayName } from "@/lib/account-display";
import { editionLabel, type AccountMeta } from "@/lib/types";
import { useAccountsStore } from "@/stores/accounts";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /**
   * 目标档位：`"domestic"`（缺省）或 `"international"`。
   * 两档位走不同域名与 `platform` 参数，登录态不通用。
   */
  edition?: string;
}

/** OAuth 扫码登录采集：发起 → 打开浏览器 → 轮询采集结果 → 入库。 */
export function OAuthLoginDialog({ open, onOpenChange, edition = "domestic" }: Props) {
  const reconcileAccounts = useAccountsStore((s) => s.reconcileAccounts);

  const [busy, setBusy] = useState(false);
  const [loginId, setLoginId] = useState<string | null>(null);
  const [uri, setUri] = useState("");
  const [error, setError] = useState("");
  const [result, setResult] = useState<AccountMeta | null>(null);

  const targetLabel = editionLabel(edition);

  const generation = useRef(0);
  const session = useRef<{ id: string; generation: number; edition: string } | null>(null);
  const starting = useRef(false);

  function cancelSession() {
    generation.current++;
    starting.current = false;
    // OAuth has no remote cancel API; discarding the generation also stops all polling.
    session.current = null;
  }

  useEffect(() => {
    cancelSession();
    setBusy(false);
    setLoginId(null);
    setUri("");
    setError("");
    setResult(null);
    return cancelSession;
  }, [open, edition]);

  function changeOpen(next: boolean) {
    if (!next) cancelSession();
    onOpenChange(next);
  }

  useEffect(() => {
    const active = session.current;
    if (!open || !loginId || !active || active.id !== loginId || active.edition !== edition) return;
    let timer: number | undefined;
    let cancelled = false;
    const current = () => !cancelled && active.generation === generation.current && session.current === active;
    const poll = async () => {
      if (!current()) return;
      try {
        const res = await api.oauthStatus(active.id);
        if (!current()) return;
        if (res.done) {
          session.current = null;
          if (res.result) {
            setResult(res.result);
            try {
              await reconcileAccounts([res.result.id]);
            } catch {
              if (!cancelled && active.generation === generation.current) {
                setError(t("账号已保存，账号列表加载失败。请重新打开账号页。"));
              }
            }
          } else {
            setLoginId(null);
            setError(res.error || t("登录失败"));
          }
          return;
        }
        if (current()) timer = window.setTimeout(poll, 1500);
      } catch (e) {
        if (current()) setError(api.asError(e));
      }
    };
    void poll();
    return () => {
      cancelled = true;
      if (timer !== undefined) window.clearTimeout(timer);
    };
  }, [open, edition, loginId, reconcileAccounts]);

  async function start() {
    if (!open || starting.current || session.current) return;
    const version = ++generation.current;
    starting.current = true;
    setBusy(true);
    setError("");
    try {
      const res = await api.oauthStart(edition);
      if (version !== generation.current) return;
      session.current = { id: res.loginId, generation: version, edition };
      setLoginId(res.loginId);
      setUri(res.verificationUri);
      await openInBrowser(res.verificationUri);
    } catch (e) {
      if (version === generation.current) setError(api.asError(e));
    } finally {
      if (version === generation.current) {
        starting.current = false;
        setBusy(false);
      }
    }
  }

  return (
    <Dialog open={open} onOpenChange={changeOpen}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>OAuth 扫码登录 · {targetLabel}</DialogTitle>
          <DialogDescription>
            在浏览器中打开验证链接，扫码授权后将自动采集账号并入库。
            当前档位为 <span className="font-medium text-foreground">{targetLabel}</span>，
            登录态与另一个版本不通用。
          </DialogDescription>
        </DialogHeader>

        {!loginId && !result && (
          <div className="space-y-3">
            <Button onClick={start} disabled={busy} className="w-full">
              {busy ? t("正在发起登录…") : t("开始扫码登录（{p0}）", { p0: (targetLabel) })}
            </Button>
          </div>
        )}

        {loginId && !result && (
          <div className="space-y-3">
            <Alert>
              <ExternalLink className="size-4" />
              <AlertDescription className="break-all">
                <a
                  href={uri}
                  target="_blank"
                  rel="noreferrer"
                  className="text-primary underline-offset-2 hover:underline"
                  onClick={(e) => {
                    // WebUI 直接使用浏览器默认链接行为，确保即使自动弹窗被拦截
                    // 也能通过用户点击打开验证页。
                    if (api.isWebui()) return;
                    e.preventDefault();
                    void openInBrowser(uri);
                  }}
                >
                  {uri}
                </a>
              </AlertDescription>
            </Alert>
            <p className="text-sm text-muted-foreground">
              {t("正在等待扫码授权，请在浏览器完成操作…")}
            </p>
          </div>
        )}

        {result && (
          <Alert>
            <AlertDescription>
              {t("已采集账号：{p0}", { p0: displayName(result) })}
            </AlertDescription>
          </Alert>
        )}

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <DialogFooter>
          <Button variant="outline" onClick={() => changeOpen(false)}>
            {t("关闭")}
          </Button>
          {result && (
            <Button onClick={() => changeOpen(false)}>{t("完成")}</Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** WebUI 使用浏览器新标签页，Tauri 使用系统 opener。 */
async function openInBrowser(url: string): Promise<void> {
  if (api.isWebui()) {
    // 浏览器环境没有 Tauri 注入的 invoke；window.open 被拦截时由弹窗中的
    // 原生链接作为兜底，因此这里不把拦截视为 OAuth 失败。
    try {
      window.open(url, "_blank", "noopener,noreferrer");
    } catch {
      // 忽略自动弹窗失败；弹窗中已展示的原生链接仍可点击。
    }
    return;
  }

  const { openUrl } = await import("@tauri-apps/plugin-opener");
  return openUrl(url);
}
