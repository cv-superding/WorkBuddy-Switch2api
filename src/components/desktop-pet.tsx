import { useCallback, useEffect, useRef, useState, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Fish, Gamepad2, Heart, House, Moon, Sun, Pin, PinOff, X, ChevronDown, Activity } from "lucide-react";
import { COMPANION_KEY, parseCompanion } from "@/lib/companion";
import { LANGS, setLang, t, useLang } from "@/lib/i18n";
import { closeDesktopPet, savePetPosition, syncPetPreferences, updatePet, useDesktopPet } from "@/stores/desktop-pet";
import { careForCompanion, useCompanionCare, watchCompanionCare } from "@/stores/companion-care";
import { careStats, type CareAction } from "@/lib/companion-care";
import { agentNames, eventLabels, formatTokens, todayTokens, todayUsage, usageLabel, usageTime, useAgentWatch, watchAgents } from "@/stores/agent-watch";
import { CometCat } from "./comet-cat";
import { useCometBehavior } from "@/hooks/use-comet-behavior";
import "./desktop-pet.css";

function readOutfit() {
  try { return parseCompanion(localStorage.getItem(COMPANION_KEY), new Date()); }
  catch { return null; }
}

function action(action: "ready" | "open") {
  return invoke<void>("desktop_pet_action", { action });
}

/** The native side creates the window hidden, and checks the lease again before showing it. */
export default function DesktopPet() {
  useLang();
  const prefs = useDesktopPet(s => s.prefs);
  const [outfit, setOutfit] = useState(readOutfit);
  const [ready, setReady] = useState(false);
  const [menu, setMenu] = useState(false);
  const [resting, setResting] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [pats, setPats] = useState(0);
  const [feedback, setFeedback] = useState("");
  const watch = useAgentWatch();
  const behavior = useCometBehavior(dragging, resting);
  useEffect(watchAgents, []);
  const care = useCompanionCare(state => state.care);
  const level = careStats(care).level;
  useEffect(watchCompanionCare, []);
  const origin = useRef<[number, number] | null>(null);
  const dragged = useRef(false);
  const carryTimer = useRef<number | undefined>(undefined);
  const markMoving = useCallback(() => {
    setDragging(true);
    window.clearTimeout(carryTimer.current);
    carryTimer.current = window.setTimeout(() => setDragging(false), 400);
  }, []);
  const cat = useRef<HTMLButtonElement>(null);
  const first = useRef<HTMLButtonElement>(null);
  const enabled = prefs.enabled && !!outfit?.enabled;

  useEffect(() => {
    if (!enabled) return;
    let live = true;
    // A hidden WebView can suspend animation frames. The native window is hidden until ready.
    queueMicrotask(() => {
      if (live) void action("ready").then(() => { if (live) setReady(true); }).catch(() => setReady(false));
    });
    const unlisten = getCurrentWindow().onMoved(({ payload }) => {
      savePetPosition(payload.x, payload.y);
      if (dragged.current) markMoving();
    })
      .catch(() => undefined);
    const sync = (event: StorageEvent) => {
      syncPetPreferences(event);
      if (event.key === null || event.key === COMPANION_KEY) setOutfit(readOutfit());
      if (event.key === "wb-switch:language") {
        const lang = LANGS.find(item => item.id === event.newValue);
        if (lang) setLang(lang.id);
      }
    };
    const dismiss = () => setMenu(false);
    window.addEventListener("storage", sync);
    window.addEventListener("blur", dismiss);
    return () => {
      live = false;
      window.clearTimeout(carryTimer.current);
      window.removeEventListener("storage", sync);
      window.removeEventListener("blur", dismiss);
      void unlisten.then(stop => stop?.());
    };
  }, [enabled, markMoving]);

  useEffect(() => {
    if (menu) first.current?.focus();
  }, [menu]);
  useEffect(() => {
    setResting(false);
    if (!prefs.rest || !ready) return;
    const timer = window.setInterval(() => setResting(true), prefs.rest * 60_000);
    return () => window.clearInterval(timer);
  }, [ready, prefs.rest]);
  useEffect(() => {
    if (!resting) return;
    const timer = window.setTimeout(() => setResting(false), 30_000);
    return () => window.clearTimeout(timer);
  }, [resting]);
  useEffect(() => {
    if (!pats) return;
    const timer = window.setTimeout(() => setPats(0), 1400);
    return () => window.clearTimeout(timer);
  }, [pats]);

  function drag(event: PointerEvent<HTMLButtonElement>) {
    if (!origin.current || !(event.buttons & 1)) return;
    if (Math.hypot(event.screenX - origin.current[0], event.screenY - origin.current[1]) < 5) return;
    origin.current = null;
    dragged.current = true;
    markMoving();
    event.currentTarget.releasePointerCapture(event.pointerId);
    // Windows acknowledges the request before its native move loop finishes.
    // Movement events keep the carried pose alive until the window settles.
    void getCurrentWindow().startDragging().catch(() => { window.clearTimeout(carryTimer.current); setDragging(false); }).finally(behavior.lookAway);
  }

  if (!enabled || !ready) return null;
  const open = () => { setMenu(false); void action("open").catch(() => setReady(false)); };
  const interact = async (next: CareAction) => {
    setResting(false);
    if (prefs.sleeping) updatePet({ sleeping: false });
    behavior.interact(next);
    setPats(value => value + 1);
    setFeedback(next === "pat" ? t("呼噜呼噜，继续摸摸～") : t("陪着你真开心"));
    const rewarded = await careForCompanion(next);
    setFeedback(rewarded ? next === "pat" ? "+2 XP · +1 ♥" : t("陪着你真开心") : next === "pat" ? t("呼噜呼噜，继续摸摸～") : t("刚刚照顾过，歇一会儿吧"));
    setMenu(false);
  };
  const last = watch.snapshot.recent[0];
  const usage = todayUsage(watch.snapshot.sources);
  const visibleNotice = behavior.notice;
  return <div data-reduced-motion={prefs.reducedMotion || undefined} className={"relative size-full select-none " + (prefs.panel ? "comet-dashboard" : "")} style={prefs.panel ? { opacity: prefs.opacity / 100 } : undefined} onContextMenu={event => { event.preventDefault(); setMenu(true); }}
    onKeyDown={event => {
      if (event.key === "Escape") { setMenu(false); cat.current?.focus(); }
      if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) { event.preventDefault(); setMenu(true); }
    }}>
    <div className="relative" style={{ height: prefs.panel ? "calc(100vh - 224px)" : "100vh" }}>
    {prefs.panel && <div className="comet-pet-heading"><span>{t("彗星喵")} <small>Lv.{level}</small></span><button type="button" aria-label={t("收起用量面板")} title={t("收起用量面板")} onClick={() => updatePet({ panel: false })}><ChevronDown className="size-4" /></button></div>}
    <button ref={cat} type="button" className="relative flex size-full touch-none cursor-grab items-end justify-center rounded-2xl outline-offset-[-3px] focus-visible:outline-2 focus-visible:outline-primary active:cursor-grabbing"
      aria-label={t("摸摸彗星猫")} aria-expanded={menu} title={t(behavior.label) + " · " + t("双击打开主窗口，右键查看更多操作")}
      style={{ opacity: prefs.panel ? 1 : prefs.opacity / 100 }}
      onPointerDown={event => {
        if (event.button !== 0) return;
        origin.current = [event.screenX, event.screenY];
        dragged.current = false;
        event.currentTarget.setPointerCapture(event.pointerId);
      }} onPointerMove={event => { behavior.lookAt(event); drag(event); }} onPointerLeave={behavior.lookAway} onPointerCancel={() => { origin.current = null; behavior.lookAway(); }} onLostPointerCapture={() => { origin.current = null; }}
      onClick={event => {
        if (menu) { setMenu(false); return; }
        if (dragged.current && event.detail) return;
        void interact("pat");
      }} onDoubleClick={() => { if (!dragged.current) open(); }}>
      <CometCat ref={behavior.catRef} scarf={outfit.scarf} accessory={outfit.accessory} mood={behavior.mood} animated
        reducedMotion={behavior.reducedMotion || (!prefs.idleMotion && (behavior.mood === "awake" || behavior.mood === "sleep"))}
        className="pointer-events-none h-[85%] w-full" />
      {pats > 0 && <span key={pats} role="status" className="comet-love pointer-events-none absolute bottom-1 flex items-center gap-1 rounded-full border bg-card px-2 py-1 text-[11px] text-rose-500 shadow-sm">
        <Heart className="size-3 fill-current" aria-hidden />{feedback}
      </span>}
      {resting && <span role="status" className="comet-love absolute top-1 rounded-full border bg-card px-2 py-1 text-xs font-medium shadow-sm">{t("起来伸个懒腰吧")}</span>}
    </button>
    {visibleNotice && <div role="status" className={"comet-agent-notice " + (visibleNotice.kind === "error" ? "comet-agent-error" : "")}>
      <div><strong>{t(agentNames[visibleNotice.source] || visibleNotice.source)} · {t(eventLabels[visibleNotice.kind])}</strong><p>{t(visibleNotice.scope === "request" ? "本次请求" : "本轮用量")} {formatTokens(visibleNotice.tokens)} tokens</p></div>
      <button type="button" aria-label={t("关闭提醒")} onClick={behavior.dismissNotice}><X className="size-3.5" /></button>
    </div>}
    </div>
    {prefs.panel && <section className="comet-usage" aria-label={t("用量统计")}>
      <div className="flex items-center justify-between gap-2"><span className="flex items-center gap-1 text-xs text-muted-foreground"><Activity className="size-3.5" aria-hidden />{t("今日记录合计")}</span><strong className="text-base tabular-nums" title={todayTokens(watch.snapshot.sources)?.toLocaleString()}>{formatTokens(todayTokens(watch.snapshot.sources))} <small className="text-[10px] font-normal text-muted-foreground">tokens</small></strong></div>
      <div className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1">{watch.snapshot.sources.map(source => <div key={source.source} title={t(usageLabel(source))} className="flex min-w-0 items-center justify-between gap-1 text-[10px]"><span className="truncate text-muted-foreground">{source.source === "workbuddy" ? t("WB 国内") : source.source === "workbuddy-ai" ? t("WB 国际") : source.source === "codebuddy-cli" ? "CB CLI" : "CB IDE"}{source.active > 0 ? " ●" : ""}</span><span className="tabular-nums" title={source.todayTokens?.toLocaleString()}>{source.todayTokens == null ? t("未读取") : formatTokens(source.todayTokens)}</span></div>)}</div>
      <dl className="mt-2 grid grid-cols-2 gap-x-4 gap-y-1 border-t pt-2 text-[10px]">{([ ["input", "输入 Token"], ["output", "输出 Token"], ["cacheRead", "缓存读取"], ["cacheWrite", "缓存写入"] ] as const).map(([key, label]) => <div key={key} className="flex items-center justify-between gap-1" title={key === "cacheRead" ? t("缓存读取已包含在输入中") : undefined}><dt className="text-muted-foreground">{t(label)}</dt><dd className="tabular-nums" title={usage?.[key].toLocaleString()}>{formatTokens(usage?.[key])}</dd></div>)}</dl>
      <p className="mt-1 text-[9px] text-muted-foreground">{watch.snapshot.usageUpdatedAt ? <>{t("用量更新于")} {usageTime(watch.snapshot.usageUpdatedAt)}</> : t("正在读取用量")}</p>
      <button type="button" onClick={open} className="comet-latest mt-2 w-full rounded-lg bg-muted/60 px-2 py-1.5 text-left text-[10px]">
        <span className="block truncate font-medium">{last ? t(agentNames[last.source] || last.source) + " · " + t(eventLabels[last.kind]) : t("任务有新状态时，彗星喵会告诉你。")}</span>
        <span className="mt-0.5 block text-muted-foreground">{watch.error ? t(watch.error) : watch.loading ? t("正在连接") : last ? t(last.scope === "request" ? "本次请求" : "本轮用量") + " " + formatTokens(last.tokens) + " tokens · " + new Date(last.at).toLocaleTimeString() : t("点击查看提醒设置")}</span>
      </button>
    </section>}
    {menu && <div role="group" aria-label={t("桌面宠物")} className={"pet-actions absolute inset-1 z-10 m-auto h-fit max-h-[calc(100%-0.5rem)] max-w-40 overflow-y-auto rounded-xl border bg-popover p-1 text-xs text-popover-foreground shadow-sm" + (prefs.panel ? "" : " comet-menu-compact")}>
      <p className="flex items-center justify-between gap-1 px-2 py-1 text-xs text-muted-foreground"><span>{t("彗星喵")} · Lv.{level}</span><button className="comet-menu-sleep" onClick={() => { behavior.toggleSleep(); setResting(false); setMenu(false); }} title={t(prefs.sleeping ? "叫醒彗星喵" : "让彗星喵睡一会儿")} aria-label={t(prefs.sleeping ? "叫醒彗星喵" : "让彗星喵睡一会儿")}>{prefs.sleeping ? <Sun /> : <Moon />}</button></p>
      <button ref={first} onClick={open} title={t("打开主窗口")}><House /><span className={prefs.panel ? undefined : "sr-only"}>{t("打开主窗口")}</span></button>
      <button onClick={() => void interact("feed")} title={t("喂食")}><Fish /><span className={prefs.panel ? undefined : "sr-only"}>{t("喂食")}</span></button>
      <button onClick={() => void interact("play")} title={t("陪玩")}><Gamepad2 /><span className={prefs.panel ? undefined : "sr-only"}>{t("陪玩")}</span></button>
      <button onClick={() => { updatePet({ panel: !prefs.panel }); setMenu(false); }} title={t(prefs.panel ? "收起用量面板" : "展开用量面板")}><Activity /><span className={prefs.panel ? undefined : "sr-only"}>{t(prefs.panel ? "收起用量面板" : "展开用量面板")}</span></button>
      <button onClick={() => { updatePet({ pinned: !prefs.pinned }); setMenu(false); cat.current?.focus(); }} title={t(prefs.pinned ? "取消置顶" : "窗口置顶")}>
        {prefs.pinned ? <PinOff /> : <Pin />}<span className={prefs.panel ? undefined : "sr-only"}>{prefs.pinned ? t("取消置顶") : t("窗口置顶")}</span>
      </button>
      <button onClick={() => { void closeDesktopPet(); }} title={t("关闭桌宠")}><X /><span className={prefs.panel ? undefined : "sr-only"}>{t("关闭桌宠")}</span></button>
    </div>}
  </div>;
}
