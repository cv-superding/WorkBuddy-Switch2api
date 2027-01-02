import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { BrowserRouter, HashRouter, Navigate, NavLink, Outlet, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import { ArrowLeftRight, Cat, ChartColumn, ChevronLeft, ChevronRight, CircleAlert, Globe, HardDrive, Loader2, Menu, Network, RotateCcw, Settings, ShieldCheck, Sparkles, UserRound, UsersRound, X } from "lucide-react";

import { cn } from "@/lib/utils";
import { accountEdition, currentAccountLabel, preferredEdition } from "@/lib/current-account";
import { defaultProfile, profileName, readProfile } from "@/lib/sidebar-profile";
import * as api from "@/lib/api";
import AccountsPage from "@/pages/AccountsPage";
import ApiProxyPage from "@/pages/ApiProxyPage";
import FreeTokensPage from "@/pages/FreeTokensPage";
import TransferPage from "@/pages/TransferPage";
import CacheMovePage from "@/pages/CacheMovePage";
import UpdateGuardPage from "@/pages/UpdateGuardPage";
import SettingsPage from "@/pages/SettingsPage";
import CompanionPage from "@/pages/CompanionPage";
import { StatusDot, AppIconMark } from "@/components/product-marks";
import { ProfileAvatar, ProfileEditor } from "@/components/sidebar-profile";
import { Dialog, DialogContent, DialogTrigger } from "@/components/ui/dialog";
import { PageErrorBoundary } from "@/components/error-boundary";
import { ApplicationUpdateHost } from "@/components/update-center";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Toaster } from "@/components/ui/sonner";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { demoModeEnabled, pagesDemoHostingEnabled } from "@/lib/demo-mode";
import { useCreditAutoRefresh } from "@/lib/use-credit-auto-refresh";
import { useWorkbuddyStatusRefresh } from "@/lib/use-workbuddy-status-refresh";
import { useAccountsStore } from "@/stores/accounts";
import { watchCompanion } from "@/stores/companion";
import { WindowsTitleBar } from "@/components/windows-title-bar";
import { t, useLang } from "@/lib/i18n";
import { LayoutDashboard, NotebookPen, Stethoscope } from "lucide-react";
import { PrivacyButton, PrivacyNotice, PrivacyWorkspaceBoundary } from "@/components/privacy";
import { usePrivacyMode, isPrivacyMode, privacyShortcut, setPrivacyMode } from "@/stores/privacy";
import OverviewPage from "@/pages/OverviewPage";

const ReportPage = lazy(() => import("@/pages/ReportPage"));
const DiagnosticsPage = lazy(() => import("@/pages/DiagnosticsPage"));

function Home() {
  const { search, hash } = useLocation();
  if (new URLSearchParams(search).has("tab")) {
    return <Navigate replace to={{ pathname: "/accounts", search, hash }} />;
  }
  return <OverviewPage />;
}

const CreditStatsPage = lazy(() => import("@/pages/CreditStatsPage").catch(statsLoadFailed));
const TokenStatsPage = lazy(() => import("@/pages/TokenStatsPage").catch(statsLoadFailed));

function statsLoadFailed(error: unknown) {
  console.error("[StatsPage] 统计页面加载失败", error);
  return { default: StatsLoadError };
}

function StatsLoadError() {
  const navigate = useNavigate();
  // 浏览器会缓存失败的模块请求，整页刷新可重置后再拉新部署的分块。
  function retryPage() {
    window.location.reload();
  }

  return (
    <div role="alert" className="flex min-h-[60vh] flex-col items-center justify-center gap-3 p-6 text-center">
      <CircleAlert className="size-8 text-destructive" aria-hidden />
      <h2 className="font-semibold">{t("统计页面加载失败")}</h2>
      <p className="text-sm text-muted-foreground">{t("重试将重新载入当前页面。")}</p>
      <div className="flex gap-2">
        <Button onClick={retryPage}>
          <RotateCcw className="size-4" aria-hidden />
          {t("重试")}
        </Button>
        <Button variant="outline" onClick={() => navigate("/accounts")}>
          {t("返回账号管理")}
        </Button>
      </div>
    </div>
  );
}

function RouteLoading() {
  return (
    <div role="status" className="flex min-h-[60vh] items-center justify-center gap-2 p-6 text-sm text-muted-foreground">
      <Loader2 className="size-4 animate-spin" aria-hidden />
      {t("加载中…")}
    </div>
  );
}

function UpdateCenter({ running, collapsed = false, privacy = false }: { running: boolean | undefined; collapsed?: boolean; privacy?: boolean }) {
  const navigate = useNavigate();
  const { pathname, search } = useLocation();
  const preferred = preferredEdition();
  const edition = accountEdition(pathname === "/accounts" || pathname === "/" ? search : "", preferred);
  const version = useAccountsStore((s) => s.status?.version);
  const domestic = useAccountsStore(s => currentAccountLabel(s.accounts, s.status?.current, "domestic"));
  const international = useAccountsStore(s => currentAccountLabel(s.accounts, s.status?.currentInternational, "international"));
  const displayedEdition = domestic && !international ? "domestic" : international && !domestic ? "international" : edition;
  const account = displayedEdition === "international" ? international : domestic;
  const accountPath = displayedEdition === preferred ? "/accounts" : "/accounts?tab=" + displayedEdition;
  const [profile, setProfile] = useState(() => demoModeEnabled ? defaultProfile : readProfile());
  const [editing, setEditing] = useState(false);
  const currentLabel = privacy ? t("匿名用户") : profileName(profile, account);
  useEffect(() => { if (privacy) setEditing(false); }, [privacy]);
  return (
    <>
      <section
        className={cn(
          "mt-3 flex min-w-0 shrink-0 items-center gap-1 border-t border-sidebar-border px-1 pt-3 short-window:mt-2 short-window:pt-2",
          collapsed && "sm:flex-col sm:px-0",
        )}
        title={`${currentLabel} · v${version || "?"}`}
      >
        <Dialog open={editing && !privacy} onOpenChange={setEditing}>
          <DialogTrigger asChild>
            <button type="button" className="ui-press relative grid size-10 shrink-0 place-items-center rounded-full hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring"
              disabled={privacy} aria-label={t(privacy ? "匿名用户" : "编辑头像和名字")} title={t(privacy ? "匿名用户" : "编辑头像和名字")}>
              {privacy ? <span className="grid size-9 place-items-center rounded-full bg-secondary text-muted-foreground"><UserRound className="size-4" aria-hidden /></span> : <ProfileAvatar avatar={profile.avatar} photo={profile.photo} name={currentLabel} />}
              <StatusDot on={Boolean(running)} className="absolute right-1 bottom-1 size-2 ring-2 ring-sidebar" />
            </button>
          </DialogTrigger>
          <DialogContent className="max-h-[90dvh] grid-cols-[minmax(0,1fr)] gap-5 overflow-y-auto rounded-2xl bg-card p-5 sm:max-w-[420px] sm:p-6">
            <ProfileEditor profile={profile} account={account}
              onCancel={() => setEditing(false)}
              onSave={next => {
                setProfile(next);
                setEditing(false);
              }} />
          </DialogContent>
        </Dialog>
        {!collapsed && (
          <button type="button" data-sidebar-link aria-label={t("app.openAccounts")}
            className="min-w-0 flex-1 cursor-pointer rounded-lg px-1 py-1 text-left hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring"
            onClick={() => navigate(accountPath)}>
            <span className="block truncate text-[13px] font-medium">{currentLabel}</span>
            <span className="block text-xs text-muted-foreground tabular-nums">v{version || "?"}</span>
          </button>
        )}
      </section>
    </>
  );
}

const NAV_GROUPS = [
  {
    title: "nav.workspace",
    items: [
      { path: "/", label: "概览", icon: LayoutDashboard },
      { path: "/accounts", label: "nav.accounts", icon: UsersRound },
      { path: "/token-stats", label: "nav.tokenStats", icon: ChartColumn },
      { path: "/credit-stats", label: "nav.creditStats", icon: Sparkles },
      { path: "/report", label: "编程报告", icon: NotebookPen },
      { path: "/companion", label: "彗星喵", icon: Cat },
    ],
  },
  {
    title: "nav.services",
    items: [
      { path: "/api-proxy/domestic", label: "nav.proxyDomestic", icon: Network },
      { path: "/api-proxy/international", label: "nav.proxyInternational", icon: Globe },
        { path: "/free-tokens", label: "无限 Token", icon: Sparkles },
    ],
  },
  {
    title: "nav.tools",
    items: [
      { path: "/transfer", label: "nav.transfer", icon: ArrowLeftRight },
      { path: "/diagnostics", label: "环境诊断", icon: Stethoscope },
      { path: "/cache-move", label: "nav.cacheMove", icon: HardDrive },
      { path: "/update-guard", label: "nav.updateGuard", icon: ShieldCheck },
    ],
  },
  { title: null, items: [{ path: "/settings", label: "nav.settings", icon: Settings }] },
];

function navigationMode() {
  if (typeof window === "undefined" || !window.matchMedia) return "wide";
  if (!window.matchMedia("(min-width: 40rem)").matches) return "mobile";
  return window.matchMedia("(min-width: 768px)").matches ? "wide" : "compact";
}

function Layout({ privacy = false }: { privacy?: boolean } = {}) {
  const running = useAccountsStore((s) => s.status?.running);
  const { pathname } = useLocation();
  const [menuOpen, setMenuOpen] = useState(false);
  const [mode, setMode] = useState(navigationMode);
  // Each new window starts expanded; a manual collapse lasts for this session.
  const [wideCollapsed, setWideCollapsed] = useState(false);
  const compactOpen = mode === "compact" && menuOpen;
  const sidebarCollapsed = mode === "wide" ? wideCollapsed : !menuOpen;
  const toggleRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const resize = () => setMode(navigationMode());
    window.addEventListener("resize", resize);
    resize();
    return () => window.removeEventListener("resize", resize);
  }, []);
  useEffect(() => {
    setMenuOpen(false);
  }, [mode, pathname]);
  useEffect(() => {
    if (!menuOpen) return;
    function dismiss(event: KeyboardEvent) {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      setMenuOpen(false);
      toggleRef.current?.focus();
    }
    window.addEventListener("keydown", dismiss);
    return () => window.removeEventListener("keydown", dismiss);
  }, [menuOpen]);

  function toggleSidebar() {
    if (mode !== "wide") return setMenuOpen(open => !open);
    setWideCollapsed(!wideCollapsed);
  }

  const page = NAV_GROUPS.flatMap((group) => group.items).find((item) => item.path === pathname);
  useLang(); // 语言切换时整棵树重渲染
  useEffect(() => {
    void useAccountsStore.getState().refreshStatus();
  }, []);
  const hasUnifiedTitleBar =
    api.isDesktop() && typeof navigator !== "undefined" && navigator.userAgent.includes("Macintosh");
  const windows = api.isDesktop() && typeof navigator !== "undefined" && navigator.userAgent.includes("Windows");
  useCreditAutoRefresh();
  useWorkbuddyStatusRefresh();
  useEffect(watchCompanion, []);

  return (
    <div className="app-shell relative flex h-dvh min-h-0 flex-col overflow-hidden bg-background sm:flex-row">
      {hasUnifiedTitleBar && <div data-tauri-drag-region className="fixed inset-x-0 top-0 z-50 h-8" aria-hidden />}
      {compactOpen && <>
        <div className="w-16 shrink-0" aria-hidden />
        <div className="absolute inset-0 z-10 bg-black/15" aria-hidden onClick={() => setMenuOpen(false)} />
      </>}
      <aside
        className={cn(
          "app-sidebar flex max-h-[85dvh] shrink-0 flex-col border-sidebar-border bg-sidebar px-3 text-sidebar-foreground max-sm:border-b sm:max-h-none sm:border-r sm:pb-4 short-window:pb-2",
          mode === "compact" ? (compactOpen ? "absolute inset-y-0 left-0 z-30 w-56 shadow-lg" : "w-16 px-2")
            : wideCollapsed ? "min-[768px]:w-16 min-[768px]:px-2" : "min-[768px]:w-52 min-[1100px]:w-56",
          hasUnifiedTitleBar ? "pt-11" : "sm:pt-5 short-window:pt-2",
        )}
      >
        <div className={cn(
          "flex items-center gap-2 px-1 max-sm:py-2 sm:mb-7 short-window:mb-3",
          sidebarCollapsed && "sm:justify-center",
        )}>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="group relative size-10 shrink-0 rounded-lg p-0 hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring/60"
            aria-expanded={!sidebarCollapsed}
            ref={toggleRef}
            aria-controls="app-nav"
            aria-label={t(sidebarCollapsed ? "app.expandSidebar" : "app.collapseSidebar")}
            title={t(sidebarCollapsed ? "app.expandSidebar" : "app.collapseSidebar")}
            onClick={toggleSidebar}
          >
            <AppIconMark size={34} />
            <span className="absolute -bottom-0.5 -right-0.5 hidden size-4 items-center justify-center rounded-full border border-sidebar bg-sidebar-accent text-sidebar-primary sm:flex" aria-hidden>
              {sidebarCollapsed ? <ChevronRight className="size-3" /> : <ChevronLeft className="size-3" />}
            </span>
          </Button>
          <div className={cn("min-w-0", sidebarCollapsed && "sm:hidden")} title={t("app.brand")}>
            <div className="font-display truncate text-[16px] leading-5 font-bold tracking-tight">WorkBuddy</div>
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] font-medium tracking-wide text-muted-foreground">Switch2api</span>
              {demoModeEnabled && (
                <Badge variant="secondary" className="rounded-sm border-0 bg-sidebar-accent px-1 py-0 text-[10px] text-sidebar-primary">
                  {t("app.demoMode")}
                </Badge>
              )}
            </div>
          </div>
          <PrivacyButton compact={sidebarCollapsed} />
          <Button variant="ghost" size="icon" className="sm:hidden" aria-expanded={menuOpen} aria-controls="app-nav" aria-label={t("app.mainNav")} onClick={toggleSidebar}>
            {menuOpen ? <X /> : <Menu />}
          </Button>
        </div>
        <div id="app-nav" className={cn("min-h-0 flex-1 flex-col max-sm:pb-3 sm:flex", menuOpen ? "flex" : "hidden")}
          onClick={event => {
            if (menuOpen && (event.target as Element).closest("a,[data-sidebar-link]")) setMenuOpen(false);
          }}>
          <nav className="sidebar-scroll flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto overscroll-contain max-sm:gap-2 short-window:gap-2" aria-label={t("app.mainNav")}>
            {NAV_GROUPS.map(({ title, items }) => (
              <div key={title ?? "settings"} className="shrink-0 space-y-1 short-window:space-y-0.5">
                {title && !sidebarCollapsed && <div className="mb-2 px-3 text-[10px] font-semibold tracking-wider text-muted-foreground/80 max-sm:hidden short-window:hidden">{t(title)}</div>}
                {items.map(({ path, label, icon: Icon }) => (
                  <Tooltip key={path}>
                    <TooltipTrigger asChild>
                      <NavLink
                        to={path}
                        end
                        className={cn(
                          "sidebar-link flex min-h-10 items-center gap-3 rounded-lg px-3 py-2 text-[13px] font-medium text-sidebar-foreground/75 outline-none hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring/60 focus-visible:ring-inset aria-[current=page]:bg-sidebar-accent aria-[current=page]:font-semibold aria-[current=page]:text-sidebar-primary short-window:min-h-8 short-window:py-1.5",
                          sidebarCollapsed && "sm:justify-center sm:px-2",
                        )}
                      >
                        <Icon className="size-[18px] shrink-0" strokeWidth={1.8} aria-hidden />
                        <span className={sidebarCollapsed ? "sm:sr-only" : undefined}>{t(label)}</span>
                      </NavLink>
                    </TooltipTrigger>
                    {sidebarCollapsed && <TooltipContent className="max-sm:hidden" side="right">{t(label)}</TooltipContent>}
                  </Tooltip>
                ))}
              </div>
            ))}
          </nav>
          {(!api.isWebui() || demoModeEnabled) && <UpdateCenter running={running} collapsed={sidebarCollapsed} privacy={privacy} />}
        </div>
      </aside>
      {(!api.isWebui() || demoModeEnabled) && <ApplicationUpdateHost />}
      <div className={cn("relative flex min-h-0 min-w-0 flex-1 flex-col", hasUnifiedTitleBar && "pt-8")}>
        {windows && <WindowsTitleBar />}
        {privacy && <PrivacyNotice />}
        <main inert={compactOpen} className="app-main isolate min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain">
          <PageErrorBoundary key={pathname} label={page && t(page.label)} privacy={privacy}>
            <PrivacyWorkspaceBoundary path={pathname}>
              <Suspense fallback={<RouteLoading />}><Outlet /></Suspense>
            </PrivacyWorkspaceBoundary>
          </PageErrorBoundary>
        </main>
      </div>
    </div>
  );
}

export default function App() {
  const Router = pagesDemoHostingEnabled ? HashRouter : BrowserRouter;
  const privacy = usePrivacyMode();
  useEffect(() => {
    function handleKey(event: KeyboardEvent) {
      if (!privacyShortcut(event)) return;
      event.preventDefault();
      setPrivacyMode(!isPrivacyMode());
    }
    window.addEventListener("keydown", handleKey, true);
    return () => window.removeEventListener("keydown", handleKey, true);
  }, []);

  // 白屏自愈握手：React 真的挂上了才通知 Rust。桌面端等不到这个信号，
  // 就会认为 WebView2 没把页面跑起来，自动重载 / 用干净 profile 重建窗口。
  useEffect(() => {
    api.uiReady();
  }, []);

  return (
    <TooltipProvider delayDuration={250}>
      <Router useTransitions={false}>
        <Routes>
          <Route element={<Layout privacy={privacy} />}>
            <Route path="/" element={<Home />} />
            <Route path="/accounts" element={<AccountsPage />} />
            <Route path="/report" element={<ReportPage />} />
            <Route path="/diagnostics" element={<DiagnosticsPage />} />
            <Route path="/credit-stats" element={<CreditStatsPage />} />
            <Route path="/token-stats" element={<TokenStatsPage />} />
            {/* 国内版 / 国际版各一个独立入口：凭证、模型列表、账号名单都互不相通 */}
            <Route path="/api-proxy" element={<Navigate to="/api-proxy/domestic" replace />} />
            <Route path="/api-proxy/domestic" element={<ApiProxyPage edition="domestic" />} />
            <Route path="/api-proxy/international" element={<ApiProxyPage edition="international" />} />
            <Route path="/free-tokens" element={<FreeTokensPage />} />
            <Route path="/transfer" element={<TransferPage />} />
            <Route path="/cache-move" element={<CacheMovePage />} />
            <Route path="/update-guard" element={<UpdateGuardPage />} />
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="/companion" element={<CompanionPage />} />
            <Route path="*" element={<Navigate to="/" replace />} />
          </Route>
        </Routes>
        {!privacy && <Toaster />}
      </Router>
    </TooltipProvider>
  );
}
