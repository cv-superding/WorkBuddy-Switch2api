import { useId } from "react";
import { Monitor, RotateCcw } from "lucide-react";
import { toast } from "sonner";
import { Button } from "./ui/button";
import { Switch } from "./ui/switch";
import { t } from "@/lib/i18n";
import { checkCompanionStar, useCompanion } from "@/stores/companion";
import { PET_SIZES, REST_MINUTES, resetPetPosition, updatePet, useDesktopPet } from "@/stores/desktop-pet";

export function DesktopPetSettings({ compact = false }: { compact?: boolean }) {
  const id = useId();
  const { prefs, failed } = useDesktopPet();
  const verified = useCompanion(s => s.star === "starred" && s.companion.enabled);
  const checking = useCompanion(s => s.checking);
  function save(patch: Parameters<typeof updatePet>[0]) {
    if (!updatePet(patch)) toast.error(t("无法保存桌宠设置，请检查本机存储。"));
  }
  return <div className={compact ? "rounded-xl border px-3 py-2.5" : "py-4"}>
    <div className="flex items-center gap-3">
      <div className="min-w-0 flex-1">
        <label className="flex items-center gap-2 text-sm font-medium" htmlFor={id}>
          <Monitor aria-hidden className="size-4 text-primary" />{t("桌面宠物")}
        </label>
        <p className="mt-1 text-xs leading-5 text-muted-foreground">
          {!verified ? t("验证本项目的 GitHub Star 后可开启。复查未通过时，桌宠会自动隐藏。") :
            compact ? t("在设置中调整桌宠大小、透明度和休息提醒。") :
            t("拖动换位置，双击打开主窗口，右键查看更多操作。进入轻量模式或 Star 复查未通过时自动隐藏。")}
        </p>
        {failed && <p role="alert" className="mt-1 text-xs text-destructive">{t("桌宠窗口更新失败，请重新验证 Star 后重试。")}</p>}
      </div>
      <Switch id={id} checked={prefs.enabled} disabled={(!verified || checking) && !prefs.enabled} onCheckedChange={async enabled => {
        if (enabled) {
          await checkCompanionStar();
          if (useCompanion.getState().star !== "starred") return;
        }
        save({ enabled });
      }} />
    </div>
    {!compact && <div className="mt-4 grid gap-3 rounded-xl bg-muted/40 p-3 text-xs text-muted-foreground">
      <label className="flex items-center justify-between gap-3"><span>{t("自然小动作")}<span className="mt-1 block text-[11px]">{t("呼吸、眨眼、摆尾，偶尔伸个懒腰。")}</span></span><Switch checked={prefs.idleMotion} onCheckedChange={idleMotion => save({ idleMotion })} /></label>
      <label className="flex items-center justify-between gap-3"><span>{t("减少动态效果")}<span className="mt-1 block text-[11px]">{t("保留表情和状态，停用循环与互动动画。")}</span></span><Switch checked={prefs.reducedMotion} onCheckedChange={reducedMotion => save({ reducedMotion })} /></label>
    </div>}
    {verified && prefs.enabled && !compact && <div className="mt-3 grid min-w-0 gap-x-6 gap-y-3 rounded-xl bg-muted/50 p-3 text-xs sm:grid-cols-2">
      <label className="flex items-center justify-between gap-3">{t("悬浮用量面板")}<Switch checked={prefs.panel} onCheckedChange={panel => save({ panel })} /></label>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span>{t("桌宠大小")}</span>
        <div role="group" aria-label={t("桌宠大小")} className="flex rounded-lg border bg-card p-0.5">
          {PET_SIZES.map((size, i) => <button key={size} type="button" aria-pressed={prefs.size === size}
            className="ui-press min-h-7 min-w-9 cursor-pointer rounded-md px-2 font-medium aria-pressed:bg-primary aria-pressed:text-primary-foreground"
            onClick={() => save({ size })}>{[t("小号"), t("中号"), t("大号")][i]}</button>)}
        </div>
      </div>
      <label className="flex min-w-0 items-center gap-3">
        {t("不透明度")}
        <input type="range" min="40" max="100" step="5" value={prefs.opacity} className="min-w-0 flex-1 cursor-pointer accent-primary"
          onChange={event => save({ opacity: event.target.valueAsNumber })} />
        <span className="w-8 text-right tabular-nums">{prefs.opacity}%</span>
      </label>
      <label className="flex flex-wrap items-center justify-between gap-2">
        {t("休息提醒")}
        <select className="h-8 cursor-pointer rounded-lg border bg-card px-2" value={prefs.rest}
          onChange={event => save({ rest: Number(event.target.value) })}>
          {REST_MINUTES.map(n => <option value={n} key={n}>{n ? t("每 {n} 分钟", { n }) : t("关闭")}</option>)}
        </select>
      </label>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="flex items-center gap-2">{t("窗口置顶")}<Switch checked={prefs.pinned} onCheckedChange={pinned => save({ pinned })} /></label>
        <Button variant="outline" size="sm" onClick={resetPetPosition}><RotateCcw aria-hidden />{t("重置位置")}</Button>
      </div>
    </div>}
  </div>;
}
