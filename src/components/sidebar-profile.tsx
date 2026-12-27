import { useRef, useState, type FormEvent } from "react";
import { Camera, Check, MoonStar, MountainSnow, Sprout } from "lucide-react";
import { AppIconMark } from "@/components/product-marks";
import { Button } from "@/components/ui/button";
import { DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { cn } from "@/lib/utils";
import { t } from "@/lib/i18n";
import { demoModeEnabled } from "@/lib/demo-mode";
import {
  AVATAR_PRESETS, AVATAR_TYPES, MAX_NAME_LENGTH, avatarThumbnail, profileName, saveProfile,
  type SidebarProfile,
} from "@/lib/sidebar-profile";

const styles = {
  initial: "bg-sidebar-accent text-sidebar-primary",
  pup: "bg-amber-100 dark:bg-amber-950",
  mountain: "bg-sky-100 text-sky-700 dark:bg-sky-950 dark:text-sky-200",
  sprout: "bg-lime-100 text-lime-800 dark:bg-lime-950 dark:text-lime-200",
  moon: "bg-indigo-100 text-indigo-700 dark:bg-indigo-950 dark:text-indigo-200",
  photo: "bg-muted",
};

export function ProfileAvatar({ avatar, photo, name, large = false }: {
  avatar: SidebarProfile["avatar"]; photo: string; name: string; large?: boolean;
}) {
  const [failedPhoto, setFailedPhoto] = useState("");
  const kind = avatar === "photo" && (!photo || failedPhoto === photo) ? "initial" : avatar;
  const size = large ? 36 : 18;
  return (
    <span aria-hidden className={cn("flex shrink-0 items-center justify-center overflow-hidden rounded-full font-semibold",
      large ? "size-16 text-2xl" : "size-8 text-sm", styles[kind])}>
      {kind === "initial" && Array.from(name)[0]?.toUpperCase()}
      {kind === "pup" && <AppIconMark size={large ? 56 : 28} />}
      {kind === "mountain" && <MountainSnow size={size} />}
      {kind === "sprout" && <Sprout size={size} />}
      {kind === "moon" && <MoonStar size={size} />}
      {kind === "photo" && <img className="size-full object-cover" src={photo} alt="" onError={() => setFailedPhoto(photo)} />}
    </span>
  );
}

interface ProfileEditorProps {
  profile: SidebarProfile;
  account: string;
  onSave: (profile: SidebarProfile) => void;
  onCancel: () => void;
}

export function ProfileEditor({ profile, account, onSave, onCancel }: ProfileEditorProps) {
  const [draft, setDraft] = useState(profile);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const name = profileName(draft, account);
  const invalid = !draft.followAccount && !draft.customName.trim();
  const labels = {
    initial: t("名字首字"), pup: t("小狗"), mountain: t("雪山"), sprout: t("新芽"), moon: t("月夜"), photo: t("我的图片"),
  };

  async function selectFile(file: File) {
    setError("");
    setBusy(true);
    try {
      const photo = await avatarThumbnail(file);
      setDraft(current => ({ ...current, avatar: "photo", photo }));
    } catch {
      setError(t("图片读取失败，请选择 5 MB 以内的 JPG、PNG 或 WebP 图片。"));
    } finally {
      setBusy(false);
    }
  }

  function save(event: FormEvent) {
    event.preventDefault();
    if (invalid || busy) return;
    const next = { ...draft, customName: draft.customName.trim() };
    let saved: SidebarProfile;
    try {
      saved = demoModeEnabled ? next : saveProfile(next);
    } catch {
      setError(t("本机存储不可写，请检查可用空间后重试。"));
      return;
    }
    onSave(saved);
  }

  return (
    <>
      <DialogHeader className="gap-1 pr-6 text-left">
        <DialogTitle>{t("编辑头像和名字")}</DialogTitle>
        <DialogDescription>{demoModeEnabled ? t("仅在本次会话保留") : t("仅保存在本机，国内版和国际版共用。")}</DialogDescription>
      </DialogHeader>
      <form onSubmit={save} className="flex min-w-0 flex-col gap-5">
        <div className="flex min-w-0 items-center gap-4 rounded-xl bg-muted/60 p-3.5">
          <ProfileAvatar avatar={draft.avatar} photo={draft.photo} name={name} large />
          <div className="min-w-0 flex-1 space-y-1.5">
            <div className="truncate text-base font-semibold" title={name}>{name}</div>
            <div className="flex flex-wrap items-center gap-2">
              <input type="file" className="hidden" ref={fileInput} accept={AVATAR_TYPES.join(",")} disabled={busy}
                onChange={event => {
                  const file = event.currentTarget.files?.[0];
                  event.currentTarget.value = "";
                  if (file) void selectFile(file);
                }} />
              <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => fileInput.current?.click()}>
                <Camera aria-hidden />{busy ? t("正在处理图片…") : t("上传头像")}
              </Button>
              {draft.photo && <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => {
                setDraft({ ...draft, photo: "", avatar: draft.avatar === "photo" ? "initial" : draft.avatar });
                setError("");
              }}>{t("移除图片")}</Button>}
            </div>
          </div>
        </div>
        <div className="space-y-2.5" role="group" aria-labelledby="profile-avatar-label">
          <div className="flex items-center justify-between gap-2">
            <span id="profile-avatar-label" className="text-sm font-medium">{t("选择头像")}</span>
            <span className="text-xs text-muted-foreground">{labels[draft.avatar]}</span>
          </div>
          <div className="flex flex-wrap gap-2 sm:gap-3">
          {([...AVATAR_PRESETS, ...(draft.photo ? ["photo" as const] : [])]).map(avatar => (
            <button type="button" key={avatar} title={labels[avatar]} aria-label={labels[avatar]}
              aria-pressed={draft.avatar === avatar} disabled={busy}
              className="ui-press relative grid size-10 place-items-center rounded-full hover:bg-accent focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring disabled:opacity-50 aria-pressed:ring-2 aria-pressed:ring-primary sm:size-11"
              onClick={() => { setDraft({ ...draft, avatar }); setError(""); }}>
              <ProfileAvatar avatar={avatar} photo={draft.photo} name={name} />
              {draft.avatar === avatar && <Check aria-hidden className="absolute -right-0.5 -bottom-0.5 size-4 rounded-full bg-primary p-0.5 text-primary-foreground" />}
            </button>
          ))}
          </div>
        </div>
        <div className="space-y-2.5 border-t pt-4">
          <div className="flex items-center justify-between gap-3">
            <label className="text-sm font-medium" htmlFor="profile-follow">{t("跟随当前账号的名字")}</label>
            <Switch id="profile-follow" checked={draft.followAccount}
              onCheckedChange={followAccount => setDraft({ ...draft, followAccount })} />
          </div>
          <div className="relative">
            <Input id="profile-name" value={draft.followAccount ? name : draft.customName}
              aria-label={draft.followAccount ? t("跟随当前账号的名字") : t("自定义名字")}
              className="h-10 rounded-lg pr-16 disabled:bg-muted/60 disabled:text-muted-foreground disabled:opacity-100"
              autoComplete="off" maxLength={MAX_NAME_LENGTH} disabled={draft.followAccount}
              placeholder={t("输入名字，最多 32 个字符")} required={!draft.followAccount} aria-invalid={invalid}
              onChange={event => setDraft({ ...draft, customName: event.target.value })} />
            {!draft.followAccount && <span aria-hidden className="pointer-events-none absolute inset-y-0 right-3 flex items-center text-xs text-muted-foreground">
              {draft.customName.length} / {MAX_NAME_LENGTH}
            </span>}
          </div>
        </div>
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
        <DialogFooter className="flex-row justify-end [&_button]:min-w-20">
          <Button type="button" variant="outline" onClick={onCancel}>{t("取消")}</Button>
          <Button type="submit" disabled={busy || invalid}>{t("保存")}</Button>
        </DialogFooter>
      </form>
    </>
  );
}
