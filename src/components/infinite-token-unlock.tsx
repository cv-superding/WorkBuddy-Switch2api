import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowUpRight, Check, LogIn, Loader2, LockKeyhole, RefreshCw, Star } from "lucide-react";
import { Button } from "@/components/ui/button";
import { createGithubBrowserLogin, type GithubBrowserLogin } from "@/lib/github-browser-login";
import { GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";
import type { InfiniteTokenStar } from "@/lib/infinite-token-access";
import { t } from "@/lib/i18n";

export function InfiniteTokenUnlock({ status, checking, onCheck, feature = "无限 Token" }: { status: InfiniteTokenStar | null; checking: boolean; onCheck: () => Promise<void>; feature?: "无限 Token" | "彗星喵" }) {
  const [login, setLogin] = useState<GithubBrowserLogin | null>(null);
  const [openError, setOpenError] = useState(false);
  const check = useRef(onCheck);
  check.current = onCheck;
  const [controller] = useState(() => createGithubBrowserLogin({ invoke, onUpdate: setLogin, onComplete: () => { void check.current(); } }));
  useEffect(() => () => controller.cancel(), [controller]);
  const authorizing = login?.phase === "starting" || login?.phase === "authorizing";
  const label = status === "missingCli" || login?.phase === "missingCli" ? "请先安装 GitHub CLI，再进行浏览器授权。" : status === "unstarred" ? "当前 GitHub 账号尚未为本项目 Star。" : status === "loginRequired" ? "请先登录 GitHub，再验证项目 Star。" : status === "unavailable" ? "暂时无法验证 Star，请检查网络后重试。" : "正在检查 GitHub Star…";
  return <section className="rounded-2xl border border-border bg-card p-6 sm:p-10" aria-label={t(feature === "彗星喵" ? "解锁彗星喵" : "解锁无限 Token")}>
    <div className="mx-auto max-w-xl text-center">
      <div className="mx-auto mb-5 grid size-12 place-items-center rounded-2xl border border-amber-500/20 bg-amber-500/10 text-amber-600 dark:text-amber-400"><LockKeyhole className="size-5" /></div>
      <h2 className="text-xl font-semibold">{t(feature === "彗星喵" ? "为项目点亮 Star，解锁彗星喵" : "为项目点亮 Star，解锁无限 Token")}</h2>
      <p className="mt-3 text-sm leading-6 text-muted-foreground">{t(feature === "彗星喵" ? "使用你的 GitHub 账号完成授权，并为本项目保留 Star，即可使用彗星喵、桌面宠物和 Agent 工作提醒。" : "使用你的 GitHub 账号完成授权，并为本项目保留 Star，即可使用模型目录、渠道配置和聚合 API。")}</p>
      <ol className="my-7 grid gap-3 text-left sm:grid-cols-3">{["授权 GitHub", "为项目 Star", "验证并解锁"].map((step, index) => <li key={step} className="rounded-xl border border-border p-3 text-sm"><span className="mb-2 flex size-6 items-center justify-center rounded-full bg-muted text-xs text-muted-foreground">{index + 1}</span>{t(step)}</li>)}</ol>
      <div className="flex flex-wrap justify-center gap-2">
        <Button variant="outline" disabled={authorizing} onClick={() => void controller.start()}>{authorizing ? <Loader2 className="size-4 animate-spin" /> : <LogIn className="size-4" />}{t(authorizing ? "等待浏览器授权" : "授权 GitHub")}</Button>
        <Button variant="outline" onClick={() => { setOpenError(false); void openReleaseUrl(GITHUB_REPOSITORY_URL).catch(() => setOpenError(true)); }}><Star className="size-4" />{t("为项目 Star")}<ArrowUpRight className="size-3.5" /></Button>
        <Button disabled={checking || authorizing} onClick={() => void onCheck()}>{checking ? <Loader2 className="size-4 animate-spin" /> : <Check className="size-4" />}{t("验证并解锁")}</Button>
      </div>
      <div className="mt-4 min-h-6 text-sm text-muted-foreground" role="status">{t(label)}{login?.phase === "authorizing" && login.userCode && <p className="mt-2">{t("授权码")} <code className="select-all rounded bg-muted px-2 py-1 font-mono text-foreground">{login.userCode}</code></p>}{login && ["failed", "expired", "cancelled"].includes(login.phase) && <p>{t("GitHub 授权未完成，请重试。")}</p>}{openError && <p>{t("无法打开项目页面，请稍后重试。")}</p>}</div>
      <p className="mt-6 flex items-start justify-center gap-2 border-t border-border pt-5 text-xs leading-5 text-muted-foreground"><RefreshCw className="mt-0.5 size-3.5 shrink-0" />{t(feature === "彗星喵" ? "使用与无限 Token 相同的 Star 验证。验证失效后暂停桌宠和任务提醒，重新验证后可开启。" : "运行期间每 60 秒复查。取消 Star 或验证失败后会暂停服务；重新验证通过后可手动启动。")}</p>
    </div>
  </section>;
}
