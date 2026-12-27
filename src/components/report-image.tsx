import { useState, type RefObject } from "react";
import { ImageDown } from "lucide-react";
import { toast } from "sonner";
import { Button } from "./ui/button";
import { isDesktop } from "@/lib/api";
import { GITHUB_REPO } from "@/lib/update";
import type { activitySummary } from "@/lib/companion";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";

type Report = ReturnType<typeof activitySummary>;

// Only draw the illustration and aggregate counts. Never capture the surrounding account page.
async function makePng(art: SVGSVGElement, report: Report) {
  const drawing = art.cloneNode(true) as SVGSVGElement;
  drawing.setAttribute("width", "576");
  drawing.setAttribute("height", "420");
  drawing.style.cssText = "--sun:#fffcdb;--peak:#b0e0cc;--low:#95cfb9;--spark:#eea92e";
  const image = new Image();
  image.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(new XMLSerializer().serializeToString(drawing));
  await image.decode();

  const canvas = document.createElement("canvas");
  canvas.width = 1200;
  canvas.height = 630;
  const g = canvas.getContext("2d");
  if (!g) throw new Error("Canvas unavailable");
  const gradient = g.createLinearGradient(0, 0, 1100, 570);
  gradient.addColorStop(0, "#f3faf5");
  gradient.addColorStop(1, "#c8efdc");
  g.fillStyle = gradient;
  g.fillRect(0, 0, 1200, 630);
  g.drawImage(image, 624, 210);
  g.fillStyle = "#08765f";
  g.font = "bold 34px system-ui, sans-serif";
  g.fillText(GITHUB_REPO, 72, 96);
  g.font = "bold 64px system-ui, sans-serif";
  g.fillStyle = "#163832";
  g.fillText(t("{year} 年度报告", { year: report.to.getFullYear() }), 72, 205, 820);
  g.font = "500 37px system-ui, sans-serif";
  g.fillText(t("成功切换 {n} 次账号", { n: report.switches }), 72, 322, 590);
  g.fillText(t("复制了 {copied} 段对话，共享了 {shared} 段。", { copied: report.copied, shared: report.shared }), 72, 390, 590);
  g.font = "30px system-ui, sans-serif";
  g.fillStyle = "#32695d";
  g.fillText(t("两个版本合计，有 {n} 天切过账号", { n: report.days }), 72, 470, 555);
  if (demoModeEnabled) g.fillText(t("示例数据"), 72, 555);
  return canvas.toDataURL("image/png");
}

export function ReportImage({ art, report }: { art: RefObject<SVGSVGElement | null>; report: Report }) {
  const [preview, setPreview] = useState("");
  const [saving, setSaving] = useState(false);
  const year = report.to.getFullYear();

  async function saveDesktop() {
    setSaving(true);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const png = Array.from(atob(preview.split(",")[1]), byte => byte.charCodeAt(0));
      if (await invoke<boolean>("save_companion_report", { year, png })) {
        toast.success(t("图片已保存"));
      }
    } catch {
      toast.error(t("保存失败，请选择 PNG 文件并重试"));
    } finally {
      setSaving(false);
    }
  }

  async function generate() {
    if (!art.current) return;
    try {
      setPreview(await makePng(art.current, report));
    } catch {
      toast.error(t("图片生成失败，请重试"));
    }
  }
  return (
    <div className="space-y-3 border-t pt-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-xs text-muted-foreground">{t("分享图只包含装扮和汇总数字。")}</p>
        {preview && isDesktop() && !demoModeEnabled && (
          <Button type="button" size="sm" disabled={saving} onClick={() => void saveDesktop()}>
            <ImageDown aria-hidden />{t("保存图片")}
          </Button>
        )}
        {preview && !isDesktop() && (
          <Button asChild size="sm"><a href={preview} download={"WorkBuddy-" + year + ".png"}>
            <ImageDown aria-hidden />{t("保存图片")}
          </a></Button>
        )}
        {!preview && (
          <Button type="button" size="sm" onClick={() => void generate()}><ImageDown aria-hidden />{t("生成分享图")}</Button>
        )}
      </div>
      {preview && <img className="w-full rounded-xl" src={preview} alt={t("年度报告")} />}
    </div>
  );
}
