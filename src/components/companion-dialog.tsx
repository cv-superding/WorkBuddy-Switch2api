import { useEffect, useRef, useState } from "react";
import { CalendarDays, ChevronDown, Clock3, LockKeyhole, PawPrint, RefreshCw, Star } from "lucide-react";
import { toast } from "sonner";
import { CometCat } from "./comet-cat";
import { Button } from "./ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle, DialogTrigger } from "./ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "./ui/tabs";
import { accountAccessNotice } from "@/lib/account-access";
import { displayName } from "@/lib/account-display";
import { ACCESSORIES, SCARVES, activeDays, activitySummary, reminders } from "@/lib/companion";
import { formatCreditAmount } from "@/lib/credit-expiry-query";
import { demoModeEnabled } from "@/lib/demo-mode";
import { getLang, t } from "@/lib/i18n";
import { GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";
import type { AccountMeta, CreditExpiry } from "@/lib/types";
import { changeCompanion, takeInvitation, useCompanion } from "@/stores/companion";
import { ReportImage } from "./report-image";

interface Props {
  accounts: AccountMeta[];
  credits: Record<string, CreditExpiry>;
  loading: Record<string, boolean>;
  edition: string;
}

type Notices = ReturnType<typeof reminders>;
const outfits = { plain: "星星", hat: "帽子", glasses: "眼镜", laptop: "电脑" };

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

function StarInvitation({ dismiss }: { dismiss: () => void }) {
  async function openProject() {
    try {
      await openReleaseUrl(GITHUB_REPOSITORY_URL);
      dismiss();
    } catch {
      toast.error(t("settings.star.openFailed"));
    }
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 border-t pt-4">
      <div className="min-w-0 flex-1 basis-52">
        <h3 className="text-sm font-medium">{t("换号时，少折腾了一点吗？")}</h3>
        <p className="mt-1 text-xs leading-5 text-muted-foreground">{t("如果有，欢迎去 GitHub 给项目点颗星。")}</p>
      </div>
      <div className="flex flex-wrap items-center gap-1">
        <Button type="button" size="sm" variant="ghost" onClick={dismiss}>{t("不再提醒")}</Button>
        <Button type="button" size="sm" onClick={() => void openProject()}><Star aria-hidden />{t("去 GitHub 点 Star")}</Button>
      </div>
    </div>
  );
}

function Journal({ now, notices, empty, edition }: { now: Date; notices: Notices; empty: boolean; edition: string }) {
  const { companion, temporary } = useCompanion();
  const [period, setPeriod] = useState("today");
  const [invite, setInvite] = useState(false);
  const art = useRef<SVGSVGElement>(null);
  const days = activeDays(companion, now);
  const today = period === "today";
  const report = activitySummary(companion, now, period === "year" ? "year" : period === "lastWeek" ? "lastWeek" : "week");
  const date = new Intl.DateTimeFormat(getLang(), { month: "short", day: "numeric" });
  const range = period === "year" ? t("{year} 年度报告", { year: now.getFullYear() })
    : date.format(report.from) + " – " + date.format(report.to);
  const mood = notices.warnings.length || notices.items.length ? "alert" : "sleep";

  function selectPeriod(next: string) {
    setPeriod(next);
    setInvite(false);
    if (next === "week") void takeInvitation(new Date()).then(setInvite);
  }

  return <>
    <DialogTitle className="flex items-center gap-2 pr-7 text-base">
      <PawPrint className="size-5 text-primary" aria-hidden />{t("彗星猫")}
      {demoModeEnabled && <span className="text-xs font-normal text-muted-foreground">{t("示例数据")}</span>}
    </DialogTitle>
    <DialogDescription className="sr-only">{t("查看积分到期提醒、切号记录和装扮")}</DialogDescription>
    <Tabs value={period} onValueChange={selectPeriod} activationMode="manual" className="min-w-0 gap-3">
      <TabsList className="h-auto max-w-full flex-wrap justify-start" aria-label={t("彗星猫")}>
        <TabsTrigger value="today">{t("今日提醒")}</TabsTrigger>
        <TabsTrigger value="week">{t("本周小结")}</TabsTrigger>
        <TabsTrigger value="lastWeek">{t("上周小结")}</TabsTrigger>
        <TabsTrigger value="year">{t("年度报告")}</TabsTrigger>
      </TabsList>
      <div className="comet-scene grid min-w-0 items-center overflow-hidden rounded-xl text-center sm:min-h-52 sm:grid-cols-[53%_47%] sm:text-left">
        <div className="min-w-0 px-4 pt-5 sm:py-5 sm:pr-0 sm:pl-6">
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
        <CometCat ref={art} scarf={companion.scarf} accessory={companion.accessory} sceneDays={days}
          mood={today ? mood : "awake"} className="w-48 self-end justify-self-center overflow-visible sm:w-full" />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-1 text-xs">
        <span className="inline-flex items-center gap-1.5 text-muted-foreground">
          <LockKeyhole className="size-3.5" aria-hidden />{temporary || demoModeEnabled ? t("仅在本次会话保留") : t("记录仅保存在本机")}
        </span>
        <div className="flex flex-wrap gap-1">
          <Button type="button" variant="ghost" size="sm" className="text-xs"
            onClick={() => changeCompanion({ scarf: (companion.scarf + 1) % SCARVES.length })}>
            <span aria-hidden className="size-3 rounded-full" style={{ backgroundColor: SCARVES[companion.scarf] }} />{t("换条围巾")}
          </Button>
          <Button type="button" variant="ghost" size="sm" className="text-xs"
            onClick={() => changeCompanion({ accessory: ACCESSORIES[(ACCESSORIES.indexOf(companion.accessory) + 1) % ACCESSORIES.length] })}>
            <RefreshCw aria-hidden />{t("换装")} · {t(outfits[companion.accessory])}
          </Button>
        </div>
      </div>
      {today && <ReminderDetails data={notices} />}
      {period === "year" && report.switches > 0 && (
        <ReportImage key={[companion.scarf, companion.accessory, days, report.from.getFullYear(),
          report.switches, report.copied, report.shared, report.days, getLang()].join("-")} art={art} report={report} />
      )}
      {period === "week" && invite && report.switches > 0 && <StarInvitation dismiss={() => setInvite(false)} />}
    </Tabs>
  </>;
}

export function CompanionDialog(props: Props) {
  const enabled = useCompanion(s => s.companion.enabled);
  return enabled ? <CompanionLauncher {...props} /> : null;
}

function CompanionLauncher({ accounts, credits, loading, edition }: Props) {
  const { companion, celebration } = useCompanion();
  const [now, setNow] = useState(() => new Date());
  const [open, setOpen] = useState(false);
  const [happy, setHappy] = useState(false);
  const lastSwitch = useRef(celebration);
  const notices = reminders(accounts, credits, loading, now);
  const alert = notices.warnings.length > 0 || notices.items.length > 0;
  const label = notices.warnings.length ? t("账号提醒") : notices.items.length ? t("积分到期提醒") : t("彗星猫");

  useEffect(() => {
    const update = () => setNow(new Date());
    const timer = window.setInterval(update, 60_000);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", update);
    };
  }, []);

  useEffect(() => {
    if (lastSwitch.current === celebration) return;
    lastSwitch.current = celebration;
    setHappy(true);
    const timer = window.setTimeout(() => setHappy(false), 1600);
    return () => window.clearTimeout(timer);
  }, [celebration]);

  return (
    <Dialog open={open} onOpenChange={next => { setNow(new Date()); setOpen(next); }}>
      <DialogTrigger asChild>
        <Button type="button" variant="ghost" className="h-10 gap-1 rounded-full bg-primary/5 pr-3 pl-1 text-xs text-primary hover:bg-primary/10" aria-label={alert ? t("彗星猫") + " · " + label : label}>
          <CometCat scarf={companion.scarf} accessory={companion.accessory} mood={happy ? "happy" : alert ? "alert" : "sleep"}
            className={happy ? "comet-hop size-9" : "comet-wake size-9"} />
          {label}
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[90dvh] min-w-0 gap-3 overflow-y-auto rounded-2xl bg-card p-4 motion-reduce:animate-none sm:max-w-[610px] sm:p-5">
        <Journal now={now} notices={notices} empty={accounts.length === 0} edition={edition} />
      </DialogContent>
    </Dialog>
  );
}
