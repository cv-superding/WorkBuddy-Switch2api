import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { createGithubBrowserLogin, type GithubBrowserLogin } from "@/lib/github-browser-login";
import { Check, Loader2, LockKeyhole, Star } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { CometCat } from "./comet-cat";
import { DesktopPetSettings } from "./desktop-pet-settings";
import { activeDays } from "@/lib/companion";
import { isDesktop } from "@/lib/api";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";
import { readStarPetClaim, STAR_PETS } from "@/lib/star-pet";
import { GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";
import { changeCompanion, checkCompanionStar, clearActivity, useCompanion } from "@/stores/companion";

export function StarVerification() {
  const { star, checking } = useCompanion();
  const [login, setLogin] = useState<GithubBrowserLogin | null>(null);
  const [controller] = useState(() => createGithubBrowserLogin({ invoke, onUpdate: setLogin, onComplete: () => { void checkCompanionStar(true); } }));
  useEffect(() => () => controller.cancel(), [controller]);
  const authorizing = login?.phase === "starting" || login?.phase === "authorizing";
  const verified = star === "starred";
  const messages = {
    locked: t("给项目点 Star 后，在这里验证并领取彗星猫。"),
    starred: t("已验证 GitHub Star"),
    unstarred: t("当前 GitHub 账号还没给项目点 Star，点星后即可验证领取。"),
    missingCli: t("尚未找到 GitHub 登录组件，安装后即可在浏览器中登录。"),
    loginRequired: t("请登录 GitHub，完成后会自动验证 Star 状态。"),
    unavailable: t("暂时无法验证，可以先登录 GitHub 后重试。"),
  };
  const open = (url: string) => void openReleaseUrl(url).catch(() => toast.error(t("settings.star.openFailed")));
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-3 py-4">
      <div className="min-w-0 flex-1 basis-60">
        <p role="status" className="flex items-center gap-2 text-sm font-medium">
          {verified ? <Check className="size-4 shrink-0 text-primary" aria-hidden /> : <LockKeyhole className="size-4 shrink-0" aria-hidden />}
          {authorizing ? t("正在等待 GitHub 浏览器授权…") : checking ? t("正在验证 GitHub Star…") : messages[star]}
        </p>
        {verified && <p className="mt-1 text-xs leading-5 text-muted-foreground">{t("验证结果在本机保留 15 天，到期后自动复查，无需每次登录。")}</p>}
        {!verified && <div className="mt-1.5 space-y-2 text-xs leading-5 text-muted-foreground">
          <p>{t("通过默认浏览器登录 GitHub，授权完成后自动验证本项目的 Star 状态。")}</p>
          {login?.phase === "starting" && <p role="status">{t("正在准备 GitHub 浏览器登录…")}</p>}
          {login?.userCode && <div role="status" className="space-y-2 rounded-lg border border-primary/20 bg-primary/5 p-3">
            <p>{t("在 GitHub 页面输入设备码，然后确认授权：")}</p>
            <code aria-label={t("GitHub 设备码")} className="block select-all text-lg font-bold tracking-widest text-foreground">{login.userCode}</code>
            <button type="button" className="text-primary underline underline-offset-2" onClick={() => open("https://github.com/login/device")}>{t(login.browserOpened ? "重新打开 GitHub 登录页" : "打开 GitHub 登录页")}</button>
          </div>}
          {login && ["failed", "expired"].includes(login.phase) && <p role="alert" className="text-destructive">{t(login.phase === "expired" ? "GitHub 授权已超时，请重新登录。" : "GitHub 授权未完成或网络暂不可用，请重试。")}</p>}
          {(star === "missingCli" || login?.phase === "missingCli") && <p>{t("浏览器登录需要 GitHub CLI 登录组件，安装后返回这里重试即可。")} <button type="button" className="text-primary underline underline-offset-2" onClick={() => open("https://cli.github.com/")}>{t("安装 GitHub 登录组件")}</button></p>}
        </div>}
      </div>
      <div className="flex flex-wrap gap-2">
        {!verified && <Button type="button" variant="outline" size="sm" disabled={checking} onClick={() => { if (authorizing) { controller.cancel(); setLogin(null); } else void controller.start(); }}>
          {authorizing && <Loader2 aria-hidden className="animate-spin" />}{t(authorizing ? "取消登录" : "登录 GitHub")}
        </Button>}
        {!verified && <Button type="button" variant="outline" size="sm" onClick={() => open(GITHUB_REPOSITORY_URL)}>
          <Star aria-hidden />{t("去 GitHub 点 Star")}
        </Button>}
        <Button type="button" size="sm" variant={verified ? "ghost" : "default"} disabled={checking || authorizing} onClick={() => void checkCompanionStar(true)}>
          {checking && <Loader2 aria-hidden className="animate-spin" />}
          {verified ? t("重新验证") : t("验证并领取")}
        </Button>
      </div>
    </div>
  );
}

export function CompanionSettings() {
  const { companion, temporary, star } = useCompanion();
  const unlocked = star === "starred";
  const desktop = isDesktop() && !demoModeEnabled;
  const [confirm, setConfirm] = useState(false);
  const [claim] = useState(() => demoModeEnabled ? null : readStarPetClaim());
  const pet = STAR_PETS.find(p => p.id === claim?.petId);
  const days = activeDays(companion, new Date());
  if (!desktop && !days && !claim) return null;

  async function clearHistory() {
    setConfirm(false);
    if (!await clearActivity()) {
      toast.error(t("本机存储不可写，仅清空了本次会话的记录。"));
    }
  }

  async function setEnabled(enabled: boolean) {
    if (!await changeCompanion({ enabled })) {
      toast.error(t("本机存储不可写，此设置仅在本次会话生效。"));
    }
  }

  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="settings-comet">
      <h2 id="settings-comet" className="px-1 text-[13px] font-medium leading-5">{t("彗星猫")}</h2>
      <Card className="min-w-0 gap-0 rounded-xl py-0 shadow-none">
        <CardContent className="divide-y px-4 sm:px-5">
          {desktop && companion.enabled && <StarVerification />}
          {desktop && <div className="flex items-center gap-3 py-4">
            {unlocked && <CometCat className="size-12 shrink-0" scarf={companion.scarf} accessory={companion.accessory} mood={companion.enabled ? "awake" : "sleep"} />}
            <div className="min-w-0 flex-1">
              <label htmlFor="comet-enabled" className="text-sm font-medium">{unlocked ? t("在账号管理页显示彗星猫") : t("显示彗星猫领取入口")}</label>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                {unlocked ? t("在本机按天汇总切换账号、复制和共享对话的次数。关闭后暂停记录。") : t("领取后可查看积分到期提醒、切号周报和装扮。关闭后暂停自动复查和记录。")}
              </p>
              {(temporary || demoModeEnabled) && <p className="mt-1 text-xs text-muted-foreground">{t("仅在本次会话保留")}</p>}
            </div>
            <Switch id="comet-enabled" checked={companion.enabled} onCheckedChange={setEnabled} />
          </div>}
          {desktop && <DesktopPetSettings />}
          {days > 0 && (
            <div className="flex flex-wrap items-center justify-between gap-2 py-3 text-xs">
              {confirm ? <>
                <span>{t("确定清空本机的彗星猫记录？此操作无法撤销。")}</span>
                <div className="flex gap-2">
                  <Button variant="ghost" size="sm" onClick={() => setConfirm(false)}>{t("取消")}</Button>
                  <Button variant="destructive" size="sm" onClick={clearHistory}>{t("确认清空")}</Button>
                </div>
              </> : <>
                <span>{t("有 {n} 天切过账号", { n: days })}</span>
                <Button type="button" size="sm" variant="outline" onClick={() => setConfirm(true)}>{t("清空统计记录")}</Button>
              </>}
            </div>
          )}
          {pet && claim && (pet.id !== "comet-cat" || unlocked) && (
            <div className="flex items-center gap-3 py-3">
              <span aria-hidden className="text-3xl">{pet.emoji}</span>
              <div>
                <h3 className="text-sm font-medium">{t("settings.star.title")} · {t(pet.name)}</h3>
                <p className="text-xs text-muted-foreground">{t("领取时项目共有 {n} 个 Star", { n: claim.starsAtClaim })}</p>
              </div>
            </div>
          )}
        </CardContent>
      </Card>
    </section>
  );
}
