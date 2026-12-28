import { useEffect } from "react";
import { Link, Outlet, useLocation } from "react-router-dom";
import { Eye, EyeOff, ShieldCheck, UserRound } from "lucide-react";
import { t, useLang } from "@/lib/i18n";
import { accountEdition, isWorkbuddyCurrent } from "@/lib/current-account";
import { editionLabel } from "@/lib/types";
import { useAccountsStore } from "@/stores/accounts";
import { setPrivacyMode, useHiddenBalance, usePrivacyMode } from "@/stores/privacy";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import OverviewPage from "@/pages/OverviewPage";

export function PrivacyButton({ compact }: { compact: boolean }) {
  const active = usePrivacyMode();
  const Icon = active ? EyeOff : Eye;
  const label = t(active ? "退出隐私模式" : "开启隐私模式");
  return <Button variant="ghost" size="icon" className={cn("ml-auto size-8 shrink-0", compact && "sm:hidden", active && "bg-sidebar-accent text-primary")}
    aria-label={label} aria-pressed={active} aria-keyshortcuts="Control+Shift+H Meta+Shift+H"
    title={label + " · Ctrl / ⌘ + Shift + H"} onClick={() => setPrivacyMode(!active)}><Icon aria-hidden /></Button>;
}

export function PrivacyProfile({ collapsed }: { collapsed: boolean }) {
  return <div className="mt-2 flex items-center gap-2 border-t pt-3 text-sm text-muted-foreground">
    <div className="grid size-10 shrink-0 place-items-center rounded-full bg-muted"><UserRound className="size-5" /></div>
    <span className={collapsed ? "sm:sr-only" : ""}>{t("匿名用户")}</span>
  </div>;
}

export function PrivacyNotice() {
  const hidden = useHiddenBalance();
  return <div className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 bg-sidebar-accent px-3 py-1 text-xs text-sidebar-primary sm:px-5">
    <span className="mr-auto inline-flex items-center gap-1.5 font-medium" role="status"><ShieldCheck className="size-4" />{t("隐私模式")}</span>
    <Button className="h-8 px-2 text-xs" size="sm" variant="ghost" onClick={() => setPrivacyMode(true, !hidden)}>{t(hidden ? "显示积分" : "隐藏积分")}</Button>
    <Button className="h-8 px-2 text-xs" size="sm" variant="ghost" onClick={() => setPrivacyMode(false)}>{t("退出隐私模式")}</Button>
  </div>;
}

function AnonymousAccounts() {
  const { search } = useLocation();
  const edition = accountEdition(search);
  const { accounts, status, fetchAll, loading, error } = useAccountsStore();
  useEffect(() => { void fetchAll(); }, [fetchAll]);
  const rows = accounts.filter(a => (a.edition === "international") === (edition === "international"));
  return <section className="mx-auto max-w-5xl space-y-5 p-4 sm:p-7">
    <h1 className="text-2xl font-semibold">{t("nav.accounts")}</h1>
    <div className="flex gap-2">{["domestic", "international"].map(key => <Button asChild key={key} variant={key === edition ? "default" : "outline"}>
      <Link to={"/accounts?tab=" + key}>{editionLabel(key)}</Link></Button>)}</div>
    <div className="divide-y rounded-2xl border bg-card text-sm">
      {error || !rows.length ? <p className="p-5 text-muted-foreground">{t(error ? "账号列表读取失败" : loading ? "加载中…" : "暂无账号")}</p> :
        rows.map((account, index) => <div key={index} className="flex flex-wrap items-center gap-3 px-5 py-4">
          <UserRound className="size-4 text-muted-foreground" />
          <strong>{t("匿名账号 {n}", { n: index + 1 })}</strong>
          {isWorkbuddyCurrent(account, status) && <span className="text-primary">{t("当前账号")}</span>}
          <span className="ml-auto text-muted-foreground">{t(account.needsRelogin || account.sessionRevoked || account.apiRefreshRejected
            ? "需关注" : account.credentialsEncrypted ? "仅桌面切换" : "已保存")}</span>
        </div>)}
    </div>
  </section>;
}

// Only mount audited views. Dialogs, tooltips and raw error messages disappear with their owner.
export function PrivateWorkspace({ path }: { path: string }) {
  useLang();
  if (["/", "/report", "/diagnostics"].includes(path)) return <Outlet />;
  if (path === "/accounts") return <AnonymousAccounts />;
  if (path === "/token-stats" || path === "/credit-stats") return <OverviewPage focus={path === "/token-stats" ? "tokens" : "credits"} />;
  return <div className="mx-auto flex min-h-[60vh] max-w-md flex-col items-center justify-center gap-4 p-6 text-center">
    <EyeOff className="size-8 text-muted-foreground" aria-hidden />
    <h1 className="text-lg font-semibold">{t("此页面含有私密信息")}</h1>
    <p className="text-sm text-muted-foreground">{t("退出隐私模式后可查看完整页面。")}</p>
    <Button variant="outline" asChild><Link to="/">{t("返回概览")}</Link></Button>
  </div>;
}
