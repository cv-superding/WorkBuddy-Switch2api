import { t } from "@/lib/i18n";
import { useEffect, useState } from "react";
import { Check, Copy, Loader2 } from "lucide-react";
import { toast } from "sonner";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import * as api from "@/lib/api";
import { accountIdentity } from "@/lib/account-display";
import { avatarTone } from "@/lib/avatar-tone";
import { copyToClipboard } from "@/lib/clipboard";
import { cn } from "@/lib/utils";
import { editionLabel, isInternational, type AccountMeta } from "@/lib/types";

/** 备注长度上限：与后端 NOTE_MAX_CHARS 保持一致。 */
const NOTE_MAX_LENGTH = 32;
/** 手机号备注长度上限：与后端 PHONE_NOTE_MAX_CHARS 保持一致。 */
const PHONE_NOTE_MAX_LENGTH = 32;

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 目标账号；为空时不渲染内容。 */
  account: AccountMeta | null;
  /** 保存成功后回调（携带更新后的账号元数据）。 */
  onSaved?: (account: AccountMeta) => void;
}

/**
 * 账号信息弹框：查看账号信息、编辑本地备注与完整手机号。卡片固定展示「备注 + 手机号」。
 * 备注与显示字段只保存在本机账号库，不影响官方登录数据。
 */
export function AccountInfoDialog({ open, onOpenChange, account, onSaved }: Props) {
  const [note, setNote] = useState("");
  const [phoneNote, setPhoneNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [copiedField, setCopiedField] = useState<"uid" | "phone" | null>(null);
  // 关闭时父组件会清空 account：保留最后一次的账号继续渲染，让退出动画播完再卸载。
  const [snapshot, setSnapshot] = useState<AccountMeta | null>(null);

  // 每次打开按目标账号重置草稿状态。
  useEffect(() => {
    if (open && account) {
      setNote(account.note ?? "");
      setPhoneNote(account.phoneNote ?? "");
      setBusy(false);
      setCopiedField(null);
    }
  }, [open, account]);

  useEffect(() => {
    if (account) setSnapshot(account);
  }, [account]);

  const current = account ?? snapshot;
  if (!current) return null;

  // 闭包内收窄：函数参数在闭包里不被 TS 收窄，先取到局部常量。
  const accountId = current.id;
  // 头部身份区展示官方字段（昵称 / 手机号 / 邮箱），不随本地显示偏好变化。
  const name = current.nickname ?? current.uid ?? current.id ?? t("未命名账号");
  const subtitle = current.phoneNumber ?? accountIdentity(current);
  const uid = current.uid;

  async function copyText(value: string, field: "uid" | "phone") {
    try {
      await copyToClipboard(value);
      setCopiedField(field);
      toast.success(t("已复制"));
      window.setTimeout(() => setCopiedField((prev) => (prev === field ? null : prev)), 1500);
    } catch (e) {
      toast.error(field === "phone" ? t("复制手机号失败") : t("复制 UID 失败"), {
        description: api.asError(e),
      });
    }
  }

  /** 手机号只复制自填的完整号码：官方号是脱敏的（151****8951），复制出去没有意义。 */
  function copyPhone() {
    const full = phoneNote.trim();
    if (!full) {
      toast.warning(t("官方只提供脱敏手机号，请先填写完整号码再复制"));
      return;
    }
    void copyText(full, "phone");
  }

  async function save() {
    setBusy(true);
    try {
      const res = await api.updateAccountDisplay(accountId, {
        note: note.trim() || null,
        phoneNote: phoneNote.trim() || null,
      });
      onSaved?.(res.account);
      toast.success(t("账号信息已保存"));
      onOpenChange(false);
    } catch (e) {
      toast.error(t("保存失败"), { description: api.asError(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("账号信息")}</DialogTitle>
          <DialogDescription>{t("备注与手机号仅保存在本机。")}</DialogDescription>
        </DialogHeader>

        {/* 身份区：与账号卡片同一视觉语言（色调头像 + 名称 + 档位徽标）。 */}
        <div className="flex items-center gap-3">
          <div
            className={cn(
              "flex size-11 shrink-0 items-center justify-center rounded-full text-base font-semibold",
              avatarTone(name),
            )}
            aria-hidden="true"
          >
            {name.charAt(0).toUpperCase()}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 items-center gap-2">
              <span className="truncate text-sm font-semibold" title={name}>
                {name}
              </span>
              <Badge
                variant={isInternational(current) ? "warning" : "secondary"}
                className="shrink-0 px-1.5 py-0 text-[10px] font-medium"
              >
                {editionLabel(current.edition)}
              </Badge>
            </div>
            <p className="mt-0.5 truncate text-xs text-muted-foreground" title={subtitle}>
              {subtitle}
            </p>
          </div>
        </div>

        {/* 次级字段：企业名、手机号与 UID（等宽 + 一键复制）。 */}
        <dl className="divide-y divide-border/70 rounded-lg border text-xs">
          <div className="flex items-center gap-3 px-3 py-2.5">
            <dt className="w-12 shrink-0 text-muted-foreground">{t("企业名")}</dt>
            <dd className="min-w-0 flex-1 truncate font-medium" title={current.enterpriseName ?? ""}>
              {current.enterpriseName || "—"}
            </dd>
          </div>
          <div className="flex items-center gap-3 px-3 py-2">
            <dt className="w-12 shrink-0 text-muted-foreground">{t("手机号")}</dt>
            <dd className="min-w-0 flex-1">
              <Input
                id="account-phone-note"
                value={phoneNote}
                maxLength={PHONE_NOTE_MAX_LENGTH}
                inputMode="tel"
                placeholder={current.phoneNumber ?? t("填写完整手机号")}
                className="h-8 font-mono text-[11px]"
                onChange={(e) => setPhoneNote(e.target.value)}
                aria-label={t("自填完整手机号")}
              />
            </dd>
            <button
              type="button"
              className="shrink-0 cursor-pointer rounded-md p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-40"
              onClick={copyPhone}
              aria-label={t("复制手机号（自填完整号码）")}
              title={t("复制手机号（自填完整号码）")}
            >
              {copiedField === "phone" ? (
                <Check className="size-3.5 text-primary" />
              ) : (
                <Copy className="size-3.5" />
              )}
            </button>
          </div>
          <div className="flex items-center gap-3 px-3 py-2.5">
            <dt className="w-12 shrink-0 text-muted-foreground">UID</dt>
            <dd
              className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground"
              title={uid ?? ""}
            >
              {uid ?? "—"}
            </dd>
            {uid && (
              <button
                type="button"
                className="shrink-0 cursor-pointer rounded-md p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                onClick={() => void copyText(uid, "uid")}
                aria-label={t("复制 UID")}
                title={t("复制 UID")}
              >
                {copiedField === "uid" ? (
                  <Check className="size-3.5 text-primary" />
                ) : (
                  <Copy className="size-3.5" />
                )}
              </button>
            )}
          </div>
        </dl>
        <p className="-mt-1 text-[11px] text-muted-foreground">
          {t("官方只提供脱敏手机号（如 151****8951），无法还原明文；填入完整号码后即可复制，卡片上的复制图标也会复制这个号码。仅保存在本机。")}
        </p>

        <div className="space-y-1.5">
          <div className="flex items-baseline justify-between">
            <Label htmlFor="account-note" className="text-xs font-medium text-muted-foreground">
              {t("备注")}
            </Label>
            <span className="text-[11px] tabular-nums text-muted-foreground">
              {note.length}/{NOTE_MAX_LENGTH}
            </span>
          </div>
          <Input
            id="account-note"
            value={note}
            maxLength={NOTE_MAX_LENGTH}
            placeholder={t("最多 {p0} 个字符", { p0: NOTE_MAX_LENGTH })}
            onChange={(e) => setNote(e.target.value)}
          />
        </div>

        <DialogFooter>
          <Button variant="outline" disabled={busy} onClick={() => onOpenChange(false)}>
            {t("取消")}
          </Button>
          <Button disabled={busy} onClick={() => void save()}>
            {busy && <Loader2 className="animate-spin" />}
            {t("保存")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
