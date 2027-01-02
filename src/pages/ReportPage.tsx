import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ChartColumn, ImageDown, LockKeyhole, RefreshCw, Upload, X } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { getTokenStatistics, getCachedTokenStatistics, isDesktop } from "@/lib/api";
import { useCachedTokenStatistics } from "@/lib/use-statistics-cache";
import {
  codingReport, REPORT_PERIODS, REPORT_SOURCES, reportAlias, reportBounds, reportSnapshot,
  type ReportPeriod, type ReportSnapshot, type ReportSource,
} from "@/lib/coding-report";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t, useLang } from "@/lib/i18n";
import { paintReport, REPORT_THEMES, reportFacts, reportTitle, type ReportStyle } from "@/lib/report-card";
import { avatarThumbnail, AVATAR_TYPES } from "@/lib/sidebar-profile";
import { dateKey } from "@/lib/stats-range";
import { cn } from "@/lib/utils";
import { isPrivacyMode, usePrivacyMode } from "@/stores/privacy";

function ReportSelect<K extends string>({ label, options, value, onChange }: {
  label: string; options: Record<K, string>; value: K; onChange: (value: K) => void;
}) {
  return (
    <div className="min-w-0 space-y-2">
      <span className="text-sm font-medium">{label}</span>
      <Select privacySafe value={value} onValueChange={id => onChange(id as K)}>
        <SelectTrigger className="w-full bg-card" aria-label={label}><SelectValue /></SelectTrigger>
        <SelectContent>
          {(Object.keys(options) as K[]).map(id => <SelectItem key={id} value={id}>{t(options[id])}</SelectItem>)}
        </SelectContent>
      </Select>
    </div>
  );
}

export default function ReportPage() {
  const language = useLang();
  const privacy = usePrivacyMode();
  const cachedStats = useCachedTokenStatistics();
  const [loadedSnapshot, setSnapshot] = useState<ReportSnapshot | undefined>(() => {
    const cached = getCachedTokenStatistics();
    return cached ? reportSnapshot(cached) : undefined;
  });
  const cachedSnapshot = useMemo(() => cachedStats && reportSnapshot(cachedStats), [cachedStats]);
  const snapshot = cachedSnapshot ?? loadedSnapshot;
  const [scan, setScan] = useState(0);
  const [loading, setLoading] = useState(() => !getCachedTokenStatistics());
  const [failed, setFailed] = useState(false);
  const [source, setSource] = useState<ReportSource>("all");
  const [period, setPeriod] = useState<ReportPeriod>("week");
  const [selection, setCustom] = useState<ReturnType<typeof reportBounds>>();
  const [theme, setTheme] = useState<ReportStyle["theme"]>("mint");
  const [portrait, setPortrait] = useState(false);
  const [credit, setCredit] = useState(true);
  const [alias, setAlias] = useState("");
  const [avatar, setAvatar] = useState<HTMLImageElement | null>(null);
  const [decoding, setDecoding] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveResult, setSaveResult] = useState<"saved" | "requested" | "failed">();
  const [paintFailed, setPaintFailed] = useState(false);
  const upload = useRef<HTMLInputElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const revision = useRef(0);
  const photoRevision = useRef(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setFailed(false);
    // Use the full set of local calendar days: the API's rolling 7-day cutoff can omit part of last week.
    getTokenStatistics(undefined, scan > 0).then(reportSnapshot).then(result => {
      if (!cancelled) setSnapshot(result);
    }).catch(() => {
      if (!cancelled) setFailed(true);
    }).finally(() => {
      if (!cancelled) setLoading(false);
    });
    return () => { cancelled = true; };
  }, [scan]);

  useLayoutEffect(() => {
    if (privacy) {
      setAlias("");
      setAvatar(null);
      setDecoding(false);
    }
    return () => { photoRevision.current++; };
  }, [privacy]);

  const today = snapshot?.generatedDate ?? dateKey(new Date());
  const custom = useMemo(() => selection ?? reportBounds("week", new Date(today + "T12:00:00")), [selection, today]);
  const data = useMemo(() => {
    if (!snapshot) return null;
    const bounds = period === "custom" ? custom : reportBounds(period, new Date(today + "T12:00:00"));
    return codingReport(snapshot, source, bounds);
  }, [custom, period, snapshot, source, today]);
  const validAlias = !alias.trim() || !!reportAlias(alias);

  useLayoutEffect(() => {
    setSaveResult(undefined);
    const preview = canvas.current;
    if (!preview || !data?.activeDays) return;
    try {
      paintReport(preview, data, { theme, portrait, credit, period, alias, avatar }, privacy || isPrivacyMode());
      setPaintFailed(false);
    } catch {
      setPaintFailed(true);
    }
    return () => {
      revision.current++;
      preview.width = 0; // Clear personalized pixels even if the page is being unmounted.
    };
  }, [data, language, privacy, period, theme, portrait, credit, alias, avatar]);

  async function choosePhoto(file?: File) {
    if (!file || isPrivacyMode()) return;
    const id = ++photoRevision.current;
    setDecoding(true);
    try {
      const photo = new Image();
      photo.src = await avatarThumbnail(file);
      await photo.decode();
      if (id === photoRevision.current && !isPrivacyMode()) setAvatar(photo);
    } catch {
      if (id === photoRevision.current) toast.error(t("请选择 5 MB 以内的 PNG、JPEG 或 WebP 图片"));
    } finally {
      if (id === photoRevision.current) setDecoding(false);
    }
  }

  async function save() {
    if (!canvas.current || !data?.activeDays || paintFailed || saving || !validAlias || decoding) return;
    const id = revision.current;
    const current = () => revision.current === id && privacy === isPrivacyMode();
    setSaveResult(undefined);
    setSaving(true);
    try {
      if (isDesktop()) {
        const { invoke } = await import("@tauri-apps/api/core");
        if (!current() || !canvas.current) return;
        const bytes = canvas.current.toDataURL("image/png").split(",")[1];
        const png = Array.from(atob(bytes), byte => byte.charCodeAt(0));
        const year = Number(data.end.slice(0, 4));
        const saved = await invoke<boolean>("save_companion_report", { year, png });
        if (saved && current()) setSaveResult("saved");
      } else if (current()) {
        const link = document.createElement("a");
        link.href = canvas.current.toDataURL("image/png");
        link.download = "AI-" + data.start + "-" + data.end + ".png";
        link.click();
        setSaveResult("requested");
      }
    } catch {
      if (current()) setSaveResult("failed");
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="@container mx-auto w-full max-w-[1180px] min-w-0 px-4 py-6 sm:px-8 sm:py-9 short-window:px-5 short-window:py-4">
      <header className="mb-6 flex flex-wrap items-center justify-between gap-3 short-window:mb-4">
        <div>
          <h1 className="text-[28px] font-semibold tracking-tight short-window:text-[22px]">{t("AI 编程报告")}</h1>
          <p className="mt-1 text-sm text-muted-foreground">
            {snapshot ? t("数据更新于 {p0}", { p0: new Date(snapshot.generatedAt).toLocaleString(language) }) : t("按本地日志统计 Token 用量")}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" disabled={loading} onClick={() => setScan(n => n + 1)}><RefreshCw aria-hidden />{t("刷新")}</Button>
          {!(isDesktop() && demoModeEnabled) && <Button onClick={save} disabled={!data?.activeDays || !validAlias || decoding || saving || loading || paintFailed}>
            <ImageDown aria-hidden />{saving ? t("保存中…") : t("保存 PNG")}
          </Button>}
        </div>
      </header>
      {saveResult && <p role={saveResult === "failed" ? "alert" : "status"} className={cn("mb-4 text-sm", saveResult === "failed" ? "text-destructive" : "text-primary")}>
        {t(saveResult === "failed" ? "保存失败，请选择 PNG 文件并重试" : saveResult === "saved" ? "图片已保存" : "已请求下载 PNG 图片")}
      </p>}
      {failed && <p role="alert" className="mb-4 text-sm text-destructive">{t("读取统计失败，请刷新重试。")}</p>}
      <div className="mb-5 grid gap-3 @min-[350px]:grid-cols-2 @min-[710px]:grid-cols-4">
        <ReportSelect<ReportPeriod> label={t("报告周期")} options={REPORT_PERIODS} value={period} onChange={setPeriod} />
        <ReportSelect<ReportSource> label={t("Token 数据来源")} options={REPORT_SOURCES} value={source} onChange={setSource} />
        {period === "custom" && (["start", "end"] as const).map(field => (
          <label className="flex min-w-0 flex-col justify-end gap-2 text-sm font-medium" key={field}>
            {field === "start" ? t("开始日期") : t("结束日期")}
            <Input type="date" className="bg-card" max={today} value={custom[field]} aria-invalid={!!snapshot && !data}
              onChange={event => setCustom({ ...custom, [field]: event.target.value })} />
          </label>
        ))}
      </div>
      <div className="grid items-start gap-5 @min-[780px]:grid-cols-[minmax(0,1fr)_18rem]">
        <section className="min-w-0 space-y-3" aria-label={t("分享图预览")} aria-busy={loading}>
          {data?.activeDays ? (
            <div className="flex justify-center">
              <canvas ref={canvas} role="img" aria-label={[reportTitle(period), t(REPORT_SOURCES[source]), data.start, data.end, data.total + " Tokens", ...reportFacts(data).flat()].join(" · ")}
                className={cn("h-auto w-full rounded-2xl border shadow-sm", portrait && "max-w-[420px]", paintFailed && "hidden")} />
              {paintFailed && <p role="alert">{t("图片生成失败，请重试")}</p>}
            </div>
          ) : (
            <Card role="status" className="min-h-[230px] items-center justify-center gap-3 p-6 text-center text-sm text-muted-foreground">
              <ChartColumn aria-hidden className="size-7" />
              {!snapshot ? (loading ? t("正在统计本地记录…") : t("暂无统计数据")) :
                !data ? t("请选择有效日期，最晚至统计当天，最多 366 天。") : t("所选来源在这段时间没有用量记录。")}
            </Card>
          )}
          <p className="text-xs leading-5 text-muted-foreground">{t("仅汇总有日期的本地记录。不同来源的用量直接相加，输入已包含缓存读取。")}</p>
          {data?.partial && <p role="status" className="text-xs text-amber-700 dark:text-amber-300">{t("部分日志无法解析或缺少日期，统计可能不完整。")}</p>}
        </section>
        <Card className="min-w-0 gap-4 p-4">
          <h2 className="font-semibold">{t("分享卡片")}</h2>
          <Tabs value={portrait ? "portrait" : "wide"} onValueChange={id => setPortrait(id === "portrait")}>
            <TabsList className="grid w-full grid-cols-2" aria-label={t("图片方向")}>
              <TabsTrigger value="wide">{t("横版")}</TabsTrigger><TabsTrigger value="portrait">{t("竖版")}</TabsTrigger>
            </TabsList>
          </Tabs>
          <div className="flex flex-wrap gap-2" role="group" aria-label={t("卡片配色")}>
            {(Object.keys(REPORT_THEMES) as ReportStyle["theme"][]).map(id => (
              <Button key={id} size="sm" variant="outline" aria-pressed={theme === id} onClick={() => setTheme(id)}
                className="grow gap-1 px-2 text-xs aria-pressed:border-primary aria-pressed:bg-accent">
                <span className="size-3 rounded-full" style={{ background: REPORT_THEMES[id].accent }} />{t(REPORT_THEMES[id].label)}
              </Button>
            ))}
          </div>
          <label className="flex min-h-9 cursor-pointer items-center justify-between gap-2 text-sm">
            {t("显示项目署名")}<Switch checked={credit} onCheckedChange={setCredit} />
          </label>
          <div className="space-y-3 border-t pt-4">
            {privacy ? (
              <p className="flex items-start gap-2 text-sm text-muted-foreground"><LockKeyhole aria-hidden className="mt-0.5 size-4 shrink-0" />{t("隐私模式已开启，预览和导出均为匿名。")}</p>
            ) : (
              <>
                <label className="grid gap-2 text-sm font-medium">{t("分享昵称（可选）")}
                  <Input autoComplete="off" maxLength={18} value={alias} onChange={event => setAlias(event.target.value)}
                    aria-invalid={!validAlias} placeholder={t("留空为匿名")} />
                </label>
                {!validAlias && <p role="alert" className="text-xs text-destructive">{t("请用文字开头，避免连续长数字、账号或路径。")}</p>}
                <div className="flex flex-wrap items-center gap-2">
                  <input hidden ref={upload} type="file" accept={AVATAR_TYPES.join(",")} onChange={event => {
                    void choosePhoto(event.target.files?.[0]);
                    event.target.value = "";
                  }} />
                  <Button size="sm" variant="outline" disabled={decoding} onClick={() => upload.current?.click()}>
                    <Upload aria-hidden />{avatar ? t("更换分享头像") : t("添加分享头像")}
                  </Button>
                  {avatar && <Button variant="ghost" size="icon" disabled={decoding} aria-label={t("移除头像")} onClick={() => setAvatar(null)}><X aria-hidden /></Button>}
                </div>
                <p className="text-xs leading-5 text-muted-foreground">{t("昵称和头像仅用于本次分享，不会读取账号资料或项目路径。")}</p>
              </>
            )}
          </div>
        </Card>
      </div>
    </div>
  );
}
