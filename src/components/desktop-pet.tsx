import { useEffect, useRef, useState, type PointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Heart, House, Pin, PinOff, X } from "lucide-react";
import { COMPANION_KEY, parseCompanion } from "@/lib/companion";
import { LANGS, setLang, t, useLang } from "@/lib/i18n";
import { savePetPosition, syncPetPreferences, updatePet, useDesktopPet } from "@/stores/desktop-pet";
import { CometCat } from "./comet-cat";
import "./desktop-pet.css";

function readOutfit() {
  try { return parseCompanion(localStorage.getItem(COMPANION_KEY), new Date()); }
  catch { return null; }
}

function action(action: "ready" | "open" | "close") {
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
  const [pats, setPats] = useState(0);
  const origin = useRef<[number, number] | null>(null);
  const dragged = useRef(false);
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
    const unlisten = getCurrentWindow().onMoved(({ payload }) => savePetPosition(payload.x, payload.y))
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
      window.removeEventListener("storage", sync);
      window.removeEventListener("blur", dismiss);
      void unlisten.then(stop => stop?.());
    };
  }, [enabled]);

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
    event.currentTarget.releasePointerCapture(event.pointerId);
    void getCurrentWindow().startDragging().catch(() => undefined);
  }

  if (!enabled || !ready) return null;
  const open = () => { setMenu(false); void action("open").catch(() => setReady(false)); };
  return <div className="relative size-full select-none" onContextMenu={event => { event.preventDefault(); setMenu(true); }}
    onKeyDown={event => {
      if (event.key === "Escape") { setMenu(false); cat.current?.focus(); }
      if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) { event.preventDefault(); setMenu(true); }
    }}>
    <button ref={cat} type="button" className="relative flex size-full touch-none cursor-grab items-end justify-center rounded-2xl outline-offset-[-3px] focus-visible:outline-2 focus-visible:outline-primary active:cursor-grabbing"
      aria-label={t("摸摸彗星猫")} aria-expanded={menu} title={t("双击打开主窗口，右键查看更多操作")}
      style={{ opacity: prefs.opacity / 100 }}
      onPointerDown={event => {
        if (event.button !== 0) return;
        origin.current = [event.screenX, event.screenY];
        dragged.current = false;
        event.currentTarget.setPointerCapture(event.pointerId);
      }} onPointerMove={drag} onLostPointerCapture={() => { origin.current = null; }}
      onClick={event => {
        if (menu) { setMenu(false); return; }
        if (dragged.current && event.detail) return;
        setResting(false);
        setPats(n => n + 1);
      }} onDoubleClick={() => { if (!dragged.current) open(); }}>
      <CometCat scarf={outfit.scarf} accessory={outfit.accessory} mood={pats ? "happy" : resting ? "sleep" : "awake"}
        className={"pointer-events-none h-[85%] " + (pats ? "comet-hop" : "")} />
      {pats > 0 && <span key={pats} className="comet-love pointer-events-none absolute top-[9%] right-[14%] rounded-full bg-card p-1.5 text-rose-500 shadow-sm">
        <Heart className="size-4 fill-current" aria-hidden />
      </span>}
      {resting && <span role="status" className="comet-love absolute top-1 rounded-full border bg-card px-2 py-1 text-xs font-medium shadow-sm">{t("起来伸个懒腰吧")}</span>}
    </button>
    {menu && <div role="group" aria-label={t("桌面宠物")} className="pet-actions absolute inset-1 m-auto h-fit max-w-40 rounded-xl border bg-popover p-1 text-xs text-popover-foreground shadow-sm">
      <button ref={first} onClick={open}><House />{t("打开主窗口")}</button>
      <button onClick={() => { updatePet({ pinned: !prefs.pinned }); setMenu(false); cat.current?.focus(); }}>
        {prefs.pinned ? <PinOff /> : <Pin />}{prefs.pinned ? t("取消置顶") : t("窗口置顶")}
      </button>
      <button onClick={() => { void action("close").catch(() => updatePet({ enabled: false })); }}><X />{t("关闭桌宠")}</button>
    </div>}
  </div>;
}
