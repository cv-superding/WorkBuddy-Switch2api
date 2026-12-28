import { REPORT_SOURCES, reportAlias, type CodingReport, type ReportPeriod } from "./coding-report";
import { t } from "./i18n";
import { demoModeEnabled } from "./demo-mode";
import { GITHUB_REPO } from "./update";

export const REPORT_THEMES = {
  mint: { label: "薄荷", paper: "#edfaf3", ink: "#103f37", muted: "#436d60", accent: "#03755f", soft: "#99dbc4", grid: "#d4eddf" },
  night: { label: "星夜", paper: "#181a35", ink: "#faf8ff", muted: "#c4c3e0", accent: "#c4b1ff", soft: "#7d76c5", grid: "#333659" },
  peach: { label: "杏桃", paper: "#fff3e6", ink: "#582f28", muted: "#895446", accent: "#b0402c", soft: "#f4b298", grid: "#f5ddcc" },
};

export type ReportStyle = {
  theme: keyof typeof REPORT_THEMES;
  portrait: boolean;
  credit: boolean;
  period: ReportPeriod;
  alias: string;
  avatar: HTMLImageElement | null;
};

export function reportTitle(period: ReportPeriod) {
  if (period === "week" || period === "lastWeek") return t("AI 编程周报");
  if (period === "month") return t("AI 编程月报");
  if (period === "year") return t("AI 编程年报");
  if (period === "today") return t("AI 编程日报");
  return t("AI 编程报告");
}

export function reportFacts(data: CodingReport) {
  return [
    [t("活跃天数"), String(data.activeDays)],
    [t("用量记录"), data.records.toLocaleString("en-US")],
    [t("缓存命中率"), data.hitRate === null ? "—" : (data.hitRate * 100).toFixed(1) + "%"],
  ];
}

/** Preview and PNG share the same bitmap. Nothing outside this allowlist is captured. */
export function paintReport(canvas: HTMLCanvasElement, data: CodingReport, style: ReportStyle, anonymous: boolean) {
  const wide = !style.portrait;
  const width = canvas.width = wide ? 1440 : 1080;
  const height = canvas.height = wide ? 900 : 1350;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas unavailable");
  const { ink, paper, muted, accent, soft, grid } = REPORT_THEMES[style.theme];
  const left = 76;
  const right = width - left;
  const inner = right - left;
  const text = (value: string, x: number, y: number, size: number, color: string, weight = 500, max = inner, align: CanvasTextAlign = "left") => {
    ctx.textAlign = align;
    ctx.fillStyle = color;
    ctx.font = weight + " " + size + "px system-ui, sans-serif";
    ctx.fillText(value, x, y, max);
  };
  const line = (y: number) => {
    ctx.fillStyle = grid;
    ctx.fillRect(left, y, inner, 3);
  };
  ctx.fillStyle = paper;
  ctx.fillRect(0, 0, width, height);

  // Small signal mark beside the title, echoed by the activity chart.
  ctx.fillStyle = accent;
  [24, 46, 33].forEach((h, i) => ctx.fillRect(left + i * 20, 110 - h, 12, h));
  text(reportTitle(style.period), left + 80, 106, 43, ink, 700, inner - 480);
  const source = (demoModeEnabled ? t("示例数据") + " · " : "") + t(REPORT_SOURCES[data.source]);
  text(source, right, 104, 33, muted, 550, 380, "right");
  line(150);

  const span = data.start === data.end ? data.start : data.start + "  —  " + data.end;
  const dateY = wide ? 230 : 265;
  text(span, left, dateY, wide ? 34 : 39, muted, 500, data.partial ? inner * .64 : inner);
  // Keep the data warning outside the customizable footer, including in the exported PNG.
  if (data.partial) text(t("部分本地记录"), right, dateY, 31, accent, 600, inner * .33, "right");
  text(data.total.toLocaleString("en-US"), left - 5, wide ? 385 : 446, wide ? 124 : 138, ink, 750, wide ? 965 : inner);
  if (wide) text("Tokens", right, 382, 54, accent, 650, 250, "right");
  else text("Tokens", left, 516, 48, accent, 650);

  const factsY = wide ? 485 : 660;
  reportFacts(data).forEach(([label, value], i) => {
    const x = left + i * inner / 3;
    text(label, x, factsY, 32, muted, 500, inner / 3 - 24);
    text(value, x, factsY + 68, 54, ink, 650, inner / 3 - 24);
  });

  const bottom = height - 210;
  if (data.bars.length > 1) {
    const step = inner / data.bars.length;
    const top = Math.max(1, ...data.bars);
    const size = Math.min(84, step * .74);
    data.bars.forEach((value, i) => {
      const h = Math.max(5, value / top * (wide ? 94 : 232));
      ctx.fillStyle = !value ? grid : value === top ? accent : soft;
      ctx.fillRect(left + step * (i + .5) - size / 2, bottom - h, size, h);
    });
    text(data.bucketDays === 1 ? t("每日 Token 用量") : t("每 {n} 天汇总", { n: data.bucketDays }), left, bottom + 53, 31, muted);
    if (data.peak.date) text(t("单日峰值 {date}", { date: data.peak.date }), right, bottom + 53, 31, muted, 500, inner * .55, "right");
  } else {
    // There is no intraday series in the API. Use the actual daily breakdown for single-day cards.
    const input = data.input + data.cacheWrite;
    ctx.fillStyle = soft;
    ctx.fillRect(left, bottom - 34, inner, 34);
    ctx.fillStyle = accent;
    ctx.fillRect(left, bottom - 34, inner * input / Math.max(data.total, 1), 34);
    text(t("输入与缓存写入 {n}", { n: input.toLocaleString("en-US") }), left, bottom + 53, 31, muted, 500, inner * .59);
    text(t("输出 {n}", { n: data.output.toLocaleString("en-US") }), right, bottom + 53, 31, muted, 500, inner * .39, "right");
  }

  line(height - 120);
  const avatar = anonymous ? null : style.avatar;
  const name = anonymous ? "" : reportAlias(style.alias);
  if (avatar) {
    ctx.save();
    ctx.beginPath();
    ctx.arc(left + 32, height - 62, 32, 0, 2 * Math.PI);
    ctx.clip();
    ctx.drawImage(avatar, left, height - 94, 64, 64);
    ctx.restore();
  }
  const footer = name || (avatar ? "" : t("本地用量统计"));
  text(footer, left + (avatar ? 82 : 0), height - 50, 31, ink, 600, inner - (style.credit ? 430 : 0) - 82);
  if (style.credit) text(GITHUB_REPO, right, height - 50, 31, accent, 650, 410, "right");
}
