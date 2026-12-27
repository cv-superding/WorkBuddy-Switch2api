import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { t } from "@/lib/i18n";

export function WindowsTitleBar() {
  const [win] = useState(getCurrentWindow);
  const [ready, setReady] = useState(false);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    let disposed = false;
    // Keep the native caption until the webview can provide working controls.
    void win.setDecorations(false).then(() => {
      if (!disposed) setReady(true);
    }).catch(() => {});
    return () => { disposed = true; };
  }, [win]);

  useEffect(() => {
    if (!ready) return;
    let latest = 0;
    const sync = () => {
      const request = ++latest;
      void win.isMaximized().then(value => {
        if (request === latest) setMaximized(value);
      }).catch(() => {});
    };
    window.addEventListener("resize", sync);
    sync();
    return () => {
      ++latest;
      window.removeEventListener("resize", sync);
    };
  }, [ready, win]);

  if (!ready) return null;
  const controls = [
    { id: "minimize", label: t("最小化"), Icon: Minus, action: () => win.minimize() },
    { id: "maximize", label: maximized ? t("还原窗口") : t("最大化"), Icon: maximized ? Copy : Square, action: () => win.toggleMaximize() },
    { id: "close", label: t("关闭窗口"), Icon: X, action: () => win.close() },
  ];
  async function restoreCaption() {
    try {
      await win.setDecorations(true);
      setReady(false);
    } catch {
      // Keep working controls available if Windows cannot restore the native caption.
    }
  }
  return (
    <div className="relative z-20 flex h-8 shrink-0 select-none bg-background text-foreground">
      <div className="flex-1" data-tauri-drag-region aria-hidden />
      {controls.map(({ id, label, Icon, action }) => (
        <button type="button" key={id}
          className="grid w-[46px] place-items-center outline-none hover:bg-foreground/10 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring last:hover:bg-[#c42b1c] last:hover:text-white"
          title={label} aria-label={label}
          onClick={() => void action().catch(restoreCaption)}>
          <Icon aria-hidden size={Icon === Square ? 12 : 15} strokeWidth={1.5} />
        </button>
      ))}
    </div>
  );
}
