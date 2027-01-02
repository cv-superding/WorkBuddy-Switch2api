import { useEffect, useRef, useState } from "react";
import { CalendarDays, Check, ChevronDown, Clock3, Heart, House, LockKeyhole, PawPrint, Sparkles, Trees } from "lucide-react";
import { toast } from "sonner";
import { isDesktop } from "@/lib/api";
import { StarVerification } from "./companion-settings";
import { DesktopPetSettings } from "./desktop-pet-settings";
import { CometCat } from "./comet-cat";
import { Button } from "./ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle, DialogTrigger } from "./ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "./ui/tabs";
import { accountAccessNotice } from "@/lib/account-access";
import { displayName } from "@/lib/account-display";
import { ACCESSORIES, SCARVES, SCENE_MILESTONES, activeDays, activitySummary, reminders } from "@/lib/companion";
import { formatCreditAmount } from "@/lib/credit-expiry-query";
import { demoModeEnabled } from "@/lib/demo-mode";
import { getLang, t } from "@/lib/i18n";
import type { AccountMeta, CreditExpiry } from "@/lib/types";
import { changeCompanion, useCompanion } from "@/stores/companion";
import { ReportImage } from "./report-image";

interface Props {
  accounts: AccountMeta[];
  credits: Record<string, CreditExpiry>;
  loading: Record<string, boolean>;
  edition: string;
}

type Notices = ReturnType<typeof reminders>;
const outfits = { plain: "星星", hat: "帽子", glasses: "眼镜", laptop: "电脑" };
const scarfNames = ["薄荷绿", "葡萄紫", "珊瑚橙", "晴空蓝"];
const scenery = [Trees, House, Sparkles];

export function Wardrobe({ days }: { days: number }) {
  const companion = useCompanion(s => s.companion);
  const next = SCENE_MILESTONES.find(item => days < item.days);
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-xs">
        <span className="font-medium">{t("有 {n} 天切过账号", { n: days })}</span>
        <span className="text-muted-foreground">{next ? t("再切号 {n} 天，点亮{item}", { n: next.days - days, item: t(next.name) }) : t("山谷已全部点亮")}</span>
      </div>
      <ol className="grid grid-cols-3 gap-1.5">
        {SCENE_MILESTONES.map((item, index) => {
          const Icon = scenery[index];
          return <li key={item.days} data-active={days >= item.days}
            className="flex flex-wrap items-center justify-center gap-1 rounded-lg bg-muted px-1 py-2 text-xs text-muted-foreground data-[active=true]:bg-primary/10 data-[active=true]:text-primary">
            <Icon className="size-4" aria-hidden />{t(item.name)} · {item.days}
            {days >= item.days && <Check className="size-3.5" aria-label={t("已点亮")} />}
          </li>;
        })}
      </ol>
      <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3" role="group" aria-label={t("围巾")}>
        <span className="text-sm font-medium">{t("围巾")} · {t(scarfNames[companion.scarf])}</span>
        <div className="flex gap-1">
          {SCARVES.map((color, index) => (
            <button key={color} type="button" className="ui-press grid size-9 cursor-pointer place-items-center rounded-full hover:bg-muted focus-visible:outline-ring aria-pressed:ring-2 aria-pressed:ring-primary"
              aria-label={t(scarfNames[index])} title={t(scarfNames[index])} aria-pressed={companion.scarf === index}
              onClick={() => void changeCompanion({ scarf: index })}>
              <span className="grid size-6 place-items-center rounded-full text-white" style={{ backgroundColor: color }}>
                {companion.scarf === index && <Check aria-hidden className="size-4" />}
              </span>
            </button>
          ))}
        </div>
      </div>
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4" role="group" aria-label={t("换装")}>
        {ACCESSORIES.map(accessory => (
          <Button type="button" key={accessory} aria-pressed={companion.accessory === accessory}
            className="h-auto min-w-0 flex-col gap-1 rounded-xl p-2 text-xs aria-pressed:border-primary aria-pressed:bg-primary/5 aria-pressed:text-primary"
            variant="outline" onClick={() => void changeCompanion({ accessory })}>
            <CometCat scarf={companion.scarf} accessory={accessory} className="size-12" />
            {t(outfits[accessory])}
          </Button>
        ))}
      </div>
    </div>
  );
}

function timeLabel(expiry: number, today: boolean) {
  return new Date(expiry).toLocaleString(getLang(), {
    ...(today ? {} : { month: "short", day: "numeric" }), hour: "2-digit", minute: "2-digit",
  });
}

function ReminderSummary({ data, empty }: { data: Notices; empty: boolean }) {
  const { items, today, accountCount, amount, pending, unknown } = data;
  if (items.length) return <>
    <h3 className="text-xl font-semibold tracking-tight sm:text-2xl">
      <span className="text-primary tabular-nums">{formatCreditAmount(amount)} </span>
      {today ? t("积分今天到期") : t("积分将在 7 天内到期")}
    </h3>
    <p className="mt-2 text-sm">{t("共 {n} 个账号，最早于 {time} 到期", {
      n: accountCount, time: timeLabel(items[0].expiry, today),
    })}</p>
  </>;
  let message = t("未来 7 天没有积分到期");
  if (empty) message = t("添加账号后就能查看提醒");
  else if (pending) message = t("正在查询积分…");
  else if (unknown) message = t("部分积分数据暂不可用");
  return <h3 className="text-lg font-semibold">{message}</h3>;
}

function ReminderDetails({ data }: { data: Notices }) {
  const { items, today, warnings, pending, unknown } = data;
  return (
    <div className="space-y-2 text-xs">
      {warnings.map(account => (
        <div className="flex flex-wrap justify-between gap-2 rounded-lg bg-amber-500/10 px-3 py-2" key={account.id}>
          <span className="break-all">{displayName(account)}</span>
          <span className="font-medium text-amber-800 dark:text-amber-300">{accountAccessNotice(account)?.label}</span>
        </div>
      ))}
      {(unknown > 0 || pending > 0) && (
        <p className="text-muted-foreground">{t("有 {unknown} 个账号缺少有效积分数据，{pending} 个正在查询。", { unknown, pending })}</p>
      )}
      {items.length > 0 && (
        <details className="group border-t pt-2">
          <summary className="flex min-h-8 cursor-pointer list-none items-center justify-between gap-2 text-sm font-medium">
            {t("到期积分明细")}<ChevronDown className="size-4 group-open:rotate-180" aria-hidden />
          </summary>
          <ul className="divide-y">
            {items.map(({ account, amount, expiry }, index) => (
              <li key={index} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 tabular-nums">
                <span className="min-w-0 flex-1 basis-28 break-all">{displayName(account)}</span>
                <time className="text-muted-foreground">{timeLabel(expiry, today)}</time>
                <b className="font-medium">{formatCreditAmount(amount)} {t("积分")}</b>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

function Journal({ now, notices, empty, edition, welcome }: { now: Date; notices: Notices; empty: boolean; edition: string; welcome: boolean }) {
  const { companion, temporary } = useCompanion();
  const [period, setPeriod] = useState(welcome ? "wardrobe" : "today");
  const [pats, setPats] = useState(0);
  const wardrobe = period === "wardrobe";
  const art = useRef<SVGSVGElement>(null);
  const petButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (welcome) petButton.current?.focus({ preventScroll: true });
  }, [welcome]);
  useEffect(() => {
    if (!pats) return;
    const timeout = window.setTimeout(() => setPats(0), 1400);
    return () => window.clearTimeout(timeout);
  }, [pats]);
  const days = activeDays(companion, now);
  const today = period === "today";
  const report = activitySummary(companion, now, period === "year" ? "year" : period === "lastWeek" ? "lastWeek" : "week");
  const date = new Intl.DateTimeFormat(getLang(), { month: "short", day: "numeric" });
  const range = period === "year" ? t("{year} 年度报告", { year: now.getFullYear() })
    : date.format(report.from) + " – " + date.format(report.to);
  const mood = notices.warnings.length || notices.items.length ? "alert" : "sleep";

  return <>
    <DialogTitle className="flex items-center gap-2 pr-7 text-base">
      <PawPrint className="size-5 text-primary" aria-hidden />{t("彗星猫")}
      {demoModeEnabled && <span className="text-xs font-normal text-muted-foreground">{t("示例数据")}</span>}
    </DialogTitle>
    <DialogDescription className="sr-only">{t("查看积分到期提醒、切号记录和装扮")}</DialogDescription>
    <Tabs value={period} onValueChange={setPeriod} activationMode="manual" className="min-w-0 gap-3">
      <TabsList className="h-auto max-w-full flex-wrap justify-start" aria-label={t("彗星猫")}>
        <TabsTrigger value="today">{t("今日提醒")}</TabsTrigger>
        <TabsTrigger value="week">{t("本周小结")}</TabsTrigger>
        <TabsTrigger value="lastWeek">{t("上周小结")}</TabsTrigger>
        <TabsTrigger value="year">{t("年度报告")}</TabsTrigger>
        <TabsTrigger value="wardrobe">{t("换装")}</TabsTrigger>
      </TabsList>
      <div className="comet-scene grid min-w-0 items-center overflow-hidden rounded-xl text-center sm:min-h-52 sm:grid-cols-[53%_47%] sm:text-left">
        <div className="min-w-0 px-4 pt-5 sm:py-5 sm:pr-0 sm:pl-6">
          <TabsContent value="wardrobe">
            <h3 className="text-xl font-semibold">{welcome ? t("彗星猫来啦！") : t("彗星猫的衣橱")}</h3>
            <p className="mt-2 text-sm">{t("摸摸猫咪，给它挑一套装扮。")}</p>
          </TabsContent>
          <TabsContent value="today">
            <p className="mb-2 flex items-center justify-center gap-1.5 text-xs font-medium text-primary sm:justify-start">
              <Clock3 className="size-4" aria-hidden />{edition} · {date.format(now)}
            </p>
            <ReminderSummary data={notices} empty={empty} />
          </TabsContent>
          {["week", "lastWeek", "year"].map(value => (
            <TabsContent value={value} key={value}>
              <p className="mb-2 flex items-center justify-center gap-1.5 text-xs font-medium text-primary sm:justify-start">
                <CalendarDays className="size-4" aria-hidden />{range}
              </p>
              {report.switches ? <>
                <h3 className="text-xl font-semibold tracking-tight sm:text-2xl">{t("成功切换 {n} 次账号", { n: report.switches })}</h3>
                <p className="mt-2 text-sm leading-6">{t("复制了 {copied} 段对话，共享了 {shared} 段。", { copied: report.copied, shared: report.shared })}</p>
                <p className="mt-1 text-xs text-muted-foreground">{t("两个版本合计，有 {n} 天切过账号", { n: report.days })}</p>
              </> : <h3 className="text-lg font-semibold">{t("这段时间还没有切号记录")}</h3>}
            </TabsContent>
          ))}
        </div>
        <button ref={petButton} type="button" aria-label={t("摸摸彗星猫")} onClick={() => setPats(n => n + 1)}
          className="relative w-48 max-w-full cursor-pointer self-end justify-self-center rounded-xl focus-visible:outline-2 focus-visible:-outline-offset-4 focus-visible:outline-ring sm:w-full">
          <CometCat ref={art} scarf={companion.scarf} accessory={companion.accessory} sceneDays={days}
            mood={pats ? "happy" : today ? mood : "awake"} className={pats ? "comet-hop w-full" : "w-full"} />
          {pats > 0 && <span key={pats} className="comet-love absolute top-[18%] right-[12%] rounded-full bg-card p-2 text-rose-500 shadow-sm" aria-hidden>
            <Heart className="size-4 fill-current" />
          </span>}
        </button>
      </div>
      {wardrobe && <><Wardrobe days={days} /><DesktopPetSettings compact /></>}
      <div className="flex flex-wrap items-center justify-between gap-1 text-xs">
        <span className="inline-flex items-center gap-1.5 text-muted-foreground">
          <LockKeyhole className="size-3.5" aria-hidden />{temporary || demoModeEnabled ? t("仅在本次会话保留") : t("记录仅保存在本机")}
        </span>
        <span role="status" className="text-primary">{pats ? t("呼噜呼噜…") : ""}</span>
      </div>
      {today && <ReminderDetails data={notices} />}
      {period === "year" && report.switches > 0 && (
        <ReportImage key={[companion.scarf, companion.accessory, days, report.from.getFullYear(),
          report.switches, report.copied, report.shared, report.days, getLang()].join("-")} art={art} report={report} />
      )}
    </Tabs>
  </>;
}

export function CompanionDialog(props: Props) {
  const enabled = useCompanion(s => s.companion.enabled);
  if (!enabled || demoModeEnabled || !isDesktop()) return null;
  return <CompanionLauncher {...props} />;
}

function ClaimCompanion() {
  async function hide() {
    const saved = await changeCompanion({ enabled: false });
    if (saved) toast.success(t("已隐藏，可在设置里重新显示彗星猫入口。"));
    else toast.error(t("本机存储不可写，此设置仅在本次会话生效。"));
  }

  return (
    <div className="min-w-0">
      <DialogTitle className="flex items-center gap-2 pr-8 text-base">
        <PawPrint className="size-5 text-primary" aria-hidden />{t("领取彗星猫")}
      </DialogTitle>
      <DialogDescription className="mt-3 text-sm leading-6">
        {t("彗星猫会提醒你哪些积分即将到期，整理每周切号记录。摸摸它，或给它换一套装扮。")}
      </DialogDescription>
      <StarVerification />
      <button type="button" className="min-h-8 cursor-pointer text-xs text-muted-foreground hover:underline focus-visible:outline-ring" onClick={hide}>
        {t("隐藏账号页入口")}
      </button>
    </div>
  );
}

function CompanionLauncher({ accounts, credits, loading, edition }: Props) {
  const { companion, celebration, star } = useCompanion();
  const unlocked = star === "starred";
  const [welcome, setWelcome] = useState(false);
  const [now, setNow] = useState(() => new Date());
  const [open, setOpen] = useState(false);
  const [happy, setHappy] = useState(false);
  const lastSwitch = useRef(celebration);
  const notices = unlocked ? reminders(accounts, credits, loading, now) : null;
  const alert = notices && (notices.warnings.length > 0 || notices.items.length > 0);
  const label = notices?.warnings.length ? t("账号提醒") : notices?.items.length ? t("积分到期提醒") : t("彗星猫");

  useEffect(() => {
    if (!unlocked) return;
    const update = () => setNow(new Date());
    update();
    const timer = window.setInterval(update, 60_000);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", update);
    };
  }, [unlocked]);

  useEffect(() => {
    if (lastSwitch.current === celebration) return;
    lastSwitch.current = celebration;
    setHappy(true);
    const timer = window.setTimeout(() => setHappy(false), 1600);
    return () => window.clearTimeout(timer);
  }, [celebration]);

  return (
    <Dialog open={open} onOpenChange={next => {
      if (next) {
        setNow(new Date());
        setWelcome(!unlocked);
      }
      setOpen(next);
    }}>
      <DialogTrigger asChild>
        <Button type="button" variant="ghost" className="h-10 gap-1 rounded-full bg-primary/5 px-2! text-xs text-primary hover:bg-primary/10 @max-2xl:size-9 @max-2xl:p-0!"
          title={unlocked ? label : t("领取彗星猫")} aria-label={!unlocked ? t("领取彗星猫") : alert ? t("彗星猫") + " · " + label : label}>
          {unlocked ? <CometCat scarf={companion.scarf} accessory={companion.accessory} mood={happy ? "happy" : alert ? "alert" : "sleep"}
            className={happy ? "comet-hop size-9" : "comet-wake size-9"} /> : <PawPrint className="size-4" aria-hidden />}
          <span className="@max-2xl:sr-only">{unlocked ? label : t("领取彗星猫")}</span>
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[90dvh] min-w-0 grid-cols-[minmax(0,1fr)] gap-3 overflow-y-auto overscroll-contain rounded-2xl bg-card p-4 motion-reduce:animate-none sm:max-w-[610px] sm:p-5">
        {notices ? <Journal now={now} notices={notices} empty={accounts.length === 0} edition={edition} welcome={welcome} /> : <ClaimCompanion />}
      </DialogContent>
    </Dialog>
  );
}
