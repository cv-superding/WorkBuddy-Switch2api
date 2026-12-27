import { useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { CometCat } from "./comet-cat";
import { activeDays } from "@/lib/companion";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";
import { readStarPetClaim, STAR_PETS } from "@/lib/star-pet";
import { changeCompanion, clearActivity, useCompanion } from "@/stores/companion";

export function CompanionSettings() {
  const { companion, temporary } = useCompanion();
  const [confirm, setConfirm] = useState(false);
  const [claim] = useState(() => demoModeEnabled ? null : readStarPetClaim());
  const pet = STAR_PETS.find(p => p.id === claim?.petId);
  const days = activeDays(companion, new Date());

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
          <div className="flex items-center gap-3 py-4">
            <CometCat className="size-12 shrink-0" scarf={companion.scarf} accessory={companion.accessory} mood={companion.enabled ? "awake" : "sleep"} />
            <div className="min-w-0 flex-1">
              <label htmlFor="comet-enabled" className="text-sm font-medium">{t("在账号管理页显示彗星猫")}</label>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                {t("在本机按天汇总切换账号、复制和共享对话的次数。关闭后暂停记录。")}
              </p>
              {(temporary || demoModeEnabled) && <p className="mt-1 text-xs text-muted-foreground">{t("仅在本次会话保留")}</p>}
            </div>
            <Switch id="comet-enabled" checked={companion.enabled} onCheckedChange={setEnabled} />
          </div>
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
          {pet && claim && (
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
