import { ArrowUpCircle, ExternalLink } from "lucide-react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { t } from "@/lib/i18n";
import { GITHUB_RELEASE_URL, openReleaseUrl } from "@/lib/update";
import type { UpdateInfo } from "@/lib/types";

interface UpdateNoticeDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  update: UpdateInfo | null;
  onInstall: () => void;
}

export function UpdateNoticeDialog({ open, onOpenChange, update, onInstall }: UpdateNoticeDialogProps) {
  const currentUpdate = update;
  if (!currentUpdate?.latest) return null;
  const releaseUrl = currentUpdate.releaseUrl || GITHUB_RELEASE_URL;

  async function openRelease() {
    await openReleaseUrl(releaseUrl);
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <div className="mb-1 flex size-10 items-center justify-center rounded-xl bg-primary/10 text-primary">
            <ArrowUpCircle className="size-5" aria-hidden />
          </div>
          <DialogTitle>{t("settings.update.noticeTitle")}</DialogTitle>
          <DialogDescription>
            {t("settings.update.noticeDescription", {
              version: currentUpdate.latestTag || currentUpdate.latest,
            })}
          </DialogDescription>
        </DialogHeader>
        {currentUpdate.releaseName && (
          <p className="rounded-lg bg-muted/60 px-3 py-2 text-sm text-muted-foreground">{currentUpdate.releaseName}</p>
        )}
        <DialogFooter className="gap-2 sm:gap-2">
          <Button type="button" variant="outline" onClick={() => void openRelease()}>
            <ExternalLink className="size-4" aria-hidden />
            {t("settings.update.viewRelease")}
          </Button>
          <Button
            type="button"
            onClick={() => {
              onOpenChange(false);
              onInstall();
            }}
          >
            {t("settings.update.installNow")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
