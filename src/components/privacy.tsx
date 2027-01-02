import { useEffect, useRef, type ReactNode } from "react";
import { Eye, EyeOff, ShieldCheck, UserRound } from "lucide-react";
import { t, useLang } from "@/lib/i18n";
import { setPrivacyMode, useHiddenBalance, usePrivacyMode } from "@/stores/privacy";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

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
  return <div className="fixed bottom-4 left-1/2 z-40 flex max-w-[calc(100vw-2rem)] -translate-x-1/2 flex-wrap items-center gap-x-2 gap-y-1 rounded-2xl border border-primary/15 bg-card px-3 py-1.5 text-xs text-foreground shadow-lg">
    <span className="mr-auto inline-flex items-center gap-1.5 font-medium" role="status"><ShieldCheck className="size-4" />{t("隐私模式")}</span>
    <Button className="h-8 px-2 text-xs" size="sm" variant="ghost" onClick={() => setPrivacyMode(true, !hidden)}>{t(hidden ? "显示积分" : "隐藏积分")}</Button>
    <Button className="h-8 px-2 text-xs" size="sm" variant="ghost" onClick={() => setPrivacyMode(false)}>{t("退出隐私模式")}</Button>
  </div>;
}

// The original content always remains mounted and keeps its exact dimensions.
// Only audited routes can stay visible while identities and balances are hidden.
const AUDITED_ROUTES = new Set(["/", "/report", "/diagnostics", "/accounts", "/token-stats", "/credit-stats"]);

export function PrivacyWorkspaceBoundary({ path, children }: { path: string; children: ReactNode }) {
  useLang();
  const active = usePrivacyMode();
  const blocked = active && !AUDITED_ROUTES.has(path);
  const content = useRef<HTMLDivElement>(null);
  const exit = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // A shortcut can be pressed while focus is inside the newly inert region.
    if (blocked && typeof document !== "undefined" && content.current?.contains(document.activeElement)) {
      exit.current?.focus({ preventScroll: true });
    }
  }, [blocked]);
  return <div className="privacy-workspace" data-privacy-blocked={blocked || undefined}>
    <div ref={content} className="privacy-workspace-content" inert={blocked || undefined} aria-hidden={blocked || undefined}>{children}</div>
    {blocked && <div className="privacy-workspace-cover"><div className="privacy-workspace-message" role="status">
      <div className="grid size-12 place-items-center rounded-2xl bg-muted"><EyeOff className="size-5 text-muted-foreground" aria-hidden /></div>
      <h2 className="text-base font-semibold">{t("此页面含有私密信息")}</h2>
      <p className="text-sm text-muted-foreground">{t("退出隐私模式后可查看完整页面。")}</p>
      <Button ref={exit} variant="outline" onClick={() => setPrivacyMode(false)}>{t("退出隐私模式")}</Button>
    </div></div>}
  </div>;
}

// Hiding the original inline content preserves its measured width and height;
// replacing a name or number with asterisks would change wrapping and card size.
export function PrivacyText({ children, balance = false, className }: { children: ReactNode; balance?: boolean; className?: string }) {
  const privateMode = usePrivacyMode();
  const hiddenBalance = useHiddenBalance();
  const hidden = balance ? hiddenBalance : privateMode;
  return <span className={cn("privacy-text", className)} data-private={hidden || undefined}>
    <span className="privacy-text-content" aria-hidden={hidden || undefined}>{children}</span>
    {hidden && <span className="privacy-text-mask" aria-label={t(balance ? "隐藏积分" : "隐私模式")}>••••</span>}
  </span>;
}

export function PrivacyRegion({ children, balance = false, className }: { children: ReactNode; balance?: boolean; className?: string }) {
  const privateMode = usePrivacyMode();
  const hiddenBalance = useHiddenBalance();
  const hidden = balance ? hiddenBalance : privateMode;
  return <div className={cn("privacy-region", className)} data-private={hidden || undefined}>
    <div className="privacy-region-content" inert={hidden || undefined} aria-hidden={hidden || undefined}>{children}</div>
    {hidden && <div className="privacy-region-mask"><EyeOff className="size-4" aria-hidden /><span>{t(balance ? "积分已隐藏" : "隐私模式")}</span></div>}
  </div>;
}
