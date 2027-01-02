import { useEffect, useRef, useState } from "react";
import { ArrowRight, BarChart3, Bell, Heart, PawPrint, Settings2, Shirt } from "lucide-react";
import { CompanionCare } from "@/components/companion-care";
import { AgentWatch } from "@/components/agent-watch";
import { CompanionUsage } from "@/components/companion-usage";
import { CompanionSettings } from "@/components/companion-settings";
import { Wardrobe } from "@/components/companion-dialog";
import { CometCat } from "@/components/comet-cat";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { activeDays } from "@/lib/companion";
import { InfiniteTokenUnlock } from "@/components/infinite-token-unlock";
import { createInfiniteTokenAccess, type InfiniteTokenStar } from "@/lib/infinite-token-access";
import { t } from "@/lib/i18n";
import { checkCompanionStar, useCompanion } from "@/stores/companion";
import { formatTokens, todayTokens, useAgentWatch, watchAgents } from "@/stores/agent-watch";

const sections = [
  { value: "daily", label: "日常陪伴", icon: Heart },
  { value: "usage", label: "用量统计", icon: BarChart3 },
  { value: "agents", label: "Agent 提醒", icon: Bell },
  { value: "wardrobe", label: "换装衣橱", icon: Shirt },
  { value: "settings", label: "桌宠设置", icon: Settings2 },
] as const;

export default function CompanionPage() {
  const { companion, star, checking } = useCompanion();
  const [entryStar, setEntryStar] = useState<InfiniteTokenStar | null>(null);
  const [entryChecking, setEntryChecking] = useState(true);
  const [section, setSection] = useState("daily");
  const tokens = useAgentWatch(state => todayTokens(state.snapshot.sources));
  const verifier = useRef<ReturnType<typeof createInfiniteTokenAccess> | null>(null);
  const verified = entryStar === "starred" && star === "starred";
  const unlockStatus = star === "locked"
    ? entryStar === "starred" ? "unavailable" : entryStar
    : star;
  useEffect(() => {
    const controller = createInfiniteTokenAccess({
      invoke: async () => {
        await checkCompanionStar(false, true);
        return useCompanion.getState().star;
      },
      onChange: setEntryStar,
      onChecking: setEntryChecking,
    });
    verifier.current = controller;
    void controller.check();
    const check = () => { if (!document.hidden) void controller.check(); };
    const timer = window.setInterval(check, 60_000);
    window.addEventListener("focus", check);
    document.addEventListener("visibilitychange", check);
    return () => {
      controller.dispose();
      verifier.current = null;
      window.clearInterval(timer);
      window.removeEventListener("focus", check);
      document.removeEventListener("visibilitychange", check);
    };
  }, []);
  // Keep activity up to date while browsing any section, not only the alerts tab.
  useEffect(() => { if (verified) return watchAgents(); }, [verified]);
  const days = activeDays(companion, new Date());
  const preview = <CometCat scarf={companion.scarf} accessory={companion.accessory} sceneDays={days} className="w-full max-w-72" />;
  return <div className="mx-auto min-w-0 max-w-6xl space-y-6 p-4 sm:p-6 lg:p-8">
    <header className="flex items-start gap-3">
      <span className="flex size-11 shrink-0 items-center justify-center rounded-2xl bg-primary/10 text-primary"><PawPrint className="size-6" aria-hidden /></span>
      <div><h1 className="text-2xl font-semibold tracking-tight">{t("彗星喵")}</h1><p className="mt-1.5 text-sm leading-relaxed text-muted-foreground">{t("陪你工作，也陪你好好休息。")}</p></div>
    </header>
    {!verified ? <InfiniteTokenUnlock feature="彗星喵" status={unlockStatus} checking={checking || entryChecking} onCheck={() => verifier.current?.check() ?? Promise.resolve()} /> :
    <Tabs value={section} onValueChange={setSection} className="min-w-0 gap-6">
      <div className="sticky top-0 z-20 border-b bg-background/95 backdrop-blur-sm">
        <TabsList aria-label={t("彗星喵功能导航")} className="grid h-auto w-full grid-cols-5 gap-1 rounded-none bg-transparent p-0">
          {sections.map(({ value, label, icon: Icon }) => <TabsTrigger key={value} value={value} className="h-auto min-h-14 min-w-0 flex-col gap-1.5 rounded-none border-b-2 border-transparent px-1 py-3 text-xs data-[state=active]:border-primary data-[state=active]:bg-transparent data-[state=active]:text-primary data-[state=active]:shadow-none sm:flex-row sm:gap-2 sm:px-3 sm:text-sm"><Icon className="size-4 shrink-0" aria-hidden /><span>{t(label)}</span></TabsTrigger>)}
        </TabsList>
      </div>
      <TabsContent value="daily" className="min-w-0 space-y-5">
        <CompanionCare />
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border bg-card px-4 py-2"><Button variant="ghost" size="sm" onClick={() => setSection("usage")} className="text-primary"><BarChart3 className="size-4" aria-hidden />{t("今日用量")} <span className="font-semibold tabular-nums">{formatTokens(tokens)}</span><span className="text-[10px] text-muted-foreground">tokens</span><ArrowRight className="size-3.5" aria-hidden /></Button><Button variant="ghost" size="sm" onClick={() => setSection("agents")} className="text-primary">{t("管理 Agent 提醒")}<ArrowRight className="size-3.5" aria-hidden /></Button></div>
      </TabsContent>
      <TabsContent value="usage" className="min-w-0"><CompanionUsage /></TabsContent>
      <TabsContent value="agents" className="min-w-0"><AgentWatch onUsage={() => setSection("usage")} /></TabsContent>
      <TabsContent value="wardrobe" className="min-w-0">
        <div className="grid min-w-0 items-start gap-5 lg:grid-cols-[minmax(0,0.8fr)_minmax(0,1.2fr)]">
          <Card className="comet-scene min-w-0 overflow-hidden border-primary/15 lg:sticky lg:top-20"><CardContent className="flex flex-col items-center p-5 sm:p-6"><h2 className="self-start text-sm font-medium text-primary">{t("当前装扮")}</h2><div className="flex w-full justify-center py-5">{preview}</div><p className="text-center text-xs leading-5 text-primary">{t("选好装扮，桌面上的彗星喵也会一起换上。")}</p></CardContent></Card>
          <Card className="min-w-0"><CardContent className="p-5 sm:p-6"><h2 className="text-base font-semibold">{t("换装衣橱")}</h2><p className="mt-1.5 mb-5 text-xs leading-5 text-muted-foreground">{t("挑一条围巾，再搭一件喜欢的配饰。")}</p><Wardrobe days={days} /></CardContent></Card>
        </div>
      </TabsContent>
      <TabsContent value="settings" className="min-w-0"><CompanionSettings /></TabsContent>
    </Tabs>}
  </div>;
}
