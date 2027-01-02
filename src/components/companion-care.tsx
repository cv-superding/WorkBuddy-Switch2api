import { useEffect, useState } from "react";
import { Fish, Gamepad2, Heart, Moon, Sun } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { careStats, careWait, type CareAction } from "@/lib/companion-care";
import { t } from "@/lib/i18n";
import { careForCompanion, useCompanionCare, watchCompanionCare } from "@/stores/companion-care";
import { useCompanion } from "@/stores/companion";
import { updatePet, useDesktopPet } from "@/stores/desktop-pet";
import { useCometBehavior } from "@/hooks/use-comet-behavior";
import { CometCat } from "./comet-cat";

export function CompanionCare() {
  const { care, temporary } = useCompanionCare();
  const outfit = useCompanion(s => s.companion);
  const prefs = useDesktopPet(s => s.prefs);
  const behavior = useCometBehavior();
  const [now, setNow] = useState(Date.now);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const stop = watchCompanionCare();
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => { stop(); window.clearInterval(timer); };
  }, []);
  const stats = careStats(care, now);
  const actions = [{ action: "feed", label: "喂食", icon: Fish }, { action: "play", label: "陪玩", icon: Gamepad2 }, { action: "pat", label: "摸摸", icon: Heart }] as const;
  async function interact(action: CareAction) {
    setBusy(true);
    if (prefs.sleeping) updatePet({ sleeping: false });
    behavior.interact(action);
    try {
      if (await careForCompanion(action)) toast.success(t(action === "feed" ? "吃饱啦，谢谢你的照顾！" : action === "play" ? "今天也要一起开心！" : "呼噜呼噜，亲密度增加了。"));
    } finally { setBusy(false); setNow(Date.now()); }
  }
  return <Card className="@container"><CardContent className="grid gap-6 p-5 sm:p-6 @min-[520px]:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)]">
    <div className="comet-scene relative flex flex-col items-center justify-center overflow-hidden rounded-2xl px-5 py-3">
      <div className="min-w-0 py-3 text-center sm:text-left"><p className="text-xs font-medium tracking-wider text-primary">{t("今日陪伴")}</p><p role="status" className="mt-2 text-lg font-semibold text-foreground">{t(behavior.label)}</p><p className="mt-2 max-w-52 text-xs leading-5 text-muted-foreground">{t("摸摸我，喂点小鱼，一起等任务完成。")}</p><Button className="mt-3" size="sm" variant="outline" onClick={behavior.toggleSleep}>{prefs.sleeping ? <Sun aria-hidden /> : <Moon aria-hidden />}{t(prefs.sleeping ? "叫醒彗星喵" : "让彗星喵睡一会儿")}</Button></div>
      <button type="button" aria-label={t("摸摸彗星猫")} onClick={() => void interact("pat")} onPointerMove={behavior.lookAt} onPointerLeave={behavior.lookAway} className="relative h-44 w-44 shrink-0 cursor-pointer rounded-2xl focus-visible:outline-2 focus-visible:outline-ring">
        <CometCat ref={behavior.catRef} scarf={outfit.scarf} accessory={outfit.accessory} mood={behavior.mood} animated reducedMotion={behavior.reducedMotion || (!prefs.idleMotion && (behavior.mood === "awake" || behavior.mood === "sleep"))} className="pointer-events-none h-full w-full" />
      </button>
    </div>
    <div className="min-w-0 space-y-5 self-center py-2">
    <div className="flex flex-wrap items-center justify-between gap-3"><div><h2 className="text-base font-semibold">{t("一起长大")}</h2><p className="mt-1 text-sm text-muted-foreground">{t("陪伴第 {days} 天", { days: stats.days })} · {t("亲密度")} {care.bond}/100</p></div><span className="rounded-full bg-primary/10 px-3 py-1 text-sm font-semibold text-primary">Lv.{stats.level} · {t(stats.level >= 10 ? "星际伙伴" : stats.level >= 5 ? "默契搭档" : "初遇小喵")}</span></div>
    <div><div className="mb-2 flex justify-between text-xs text-muted-foreground"><span>{t("成长经验")} {care.xp}</span><span>{stats.nextXp ? t("再获得 {xp} 经验升级", { xp: stats.nextXp }) : t("已达到最高等级")}</span></div><div role="progressbar" aria-label={t("成长经验")} aria-valuenow={Math.round(stats.progress)} aria-valuemin={0} aria-valuemax={100} className="h-2 overflow-hidden rounded-full bg-muted"><div className="h-full rounded-full bg-primary transition-[width] motion-reduce:transition-none" style={{ width: `${stats.progress}%` }} /></div></div>
    <div className="grid gap-3 sm:grid-cols-2">{[{ label: "饱食度", value: stats.fullness }, { label: "心情", value: stats.happiness }].map(item => <div key={item.label} className="flex items-center justify-between rounded-xl bg-muted/50 px-4 py-3 text-sm"><span>{t(item.label)}</span><span className="font-medium tabular-nums">{item.value}/100</span></div>)}</div>
    <div className="flex flex-wrap gap-2">{actions.map(({ action, label, icon: Icon }) => { const wait = careWait(care, action, now); return <Button key={action} variant="outline" disabled={busy || wait > 0} onClick={() => void interact(action)}><Icon className="h-4 w-4" />{t(label)}{wait > 0 && <span className="text-xs text-muted-foreground">{t("{minutes} 分钟后", { minutes: Math.ceil(wait / 60_000) })}</span>}</Button>; })}</div>
    <p className="text-xs leading-relaxed text-muted-foreground">{t("喂食每 4 小时一次，陪玩每小时一次，摸摸每 30 秒一次。桌面上摸摸也会增加经验，成长进度保存在本机。")}</p>
    {temporary && <p role="status" className="text-xs text-amber-600">{t("本机存储暂不可用，本次成长仅在当前窗口保留。")}</p>}
    </div>
  </CardContent></Card>;
}
