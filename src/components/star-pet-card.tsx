import { useState } from "react";
import { ExternalLink, Loader2, PawPrint, Star } from "lucide-react";

import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { t } from "@/lib/i18n";
import {
  createStarPetClaim,
  fetchPublicStarCount,
  petForStarCount,
  readStarPetClaim,
  STAR_PETS,
  saveStarPetClaim,
  type StarPetClaim,
} from "@/lib/star-pet";
import { GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";

function petFromClaim(claim: StarPetClaim | null) {
  return claim
    ? STAR_PETS.find((candidate) => candidate.id === claim.petId) || petForStarCount(claim.starsAtClaim)
    : null;
}

export function StarPetCard() {
  const [claim, setClaim] = useState<StarPetClaim | null>(() => readStarPetClaim());
  const [openedRepo, setOpenedRepo] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const pet = petFromClaim(claim);

  async function openRepository() {
    setOpenedRepo(true);
    try {
      await openReleaseUrl(GITHUB_REPOSITORY_URL);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : t("settings.star.openFailed"));
    }
  }

  async function claimPet() {
    if (!openedRepo) {
      setError(t("settings.star.claimFirst"));
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const stars = await fetchPublicStarCount();
      const next = createStarPetClaim(stars);
      if (!saveStarPetClaim(next)) throw new Error(t("settings.star.storageFailed"));
      setClaim(next);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : t("settings.star.fetchFailed"));
    } finally {
      setLoading(false);
    }
  }

  return (
    <section className="min-w-0 space-y-2.5" aria-labelledby="settings-star-pet">
      <div className="px-1">
        <h2 id="settings-star-pet" className="text-[13px] font-medium leading-5">
          {t("settings.star.title")}
        </h2>
      </div>
      <Card className="min-w-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="space-y-4 p-4 sm:p-5">
          <div className="flex items-start gap-3">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-amber-100 text-2xl text-amber-700">
              <Star className="size-5 fill-current" aria-hidden />
            </div>
            <div className="min-w-0">
              <h3 className="text-sm font-medium">{t("settings.star.heading")}</h3>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                {t("settings.star.description")}
              </p>
            </div>
          </div>

          {pet && claim ? (
            <div className={`flex items-center gap-3 rounded-xl bg-gradient-to-br ${pet.color} p-3`}>
              <div className="flex size-14 shrink-0 items-center justify-center rounded-2xl bg-white/70 text-4xl shadow-sm">
                {pet.emoji}
              </div>
              <div className="min-w-0">
                <div className="flex items-center gap-2 text-sm font-semibold">
                  <PawPrint className="size-4" aria-hidden />
                  {pet.name}
                </div>
                <div className="mt-1 text-xs text-muted-foreground">
                  {t("settings.star.number", { number: claim.starsAtClaim.toLocaleString() })}
                </div>
                <div className="mt-0.5 text-[11px] text-muted-foreground">
                  {t("settings.star.snapshot")}
                </div>
              </div>
            </div>
          ) : (
            <div className="rounded-xl border border-dashed border-border/80 bg-muted/30 p-4 text-center text-3xl">
              ✨ 🐾 ✨
            </div>
          )}

          <div className="flex flex-wrap gap-2">
            <Button type="button" variant="outline" size="sm" onClick={() => void openRepository()}>
              <ExternalLink className="size-4" aria-hidden />
              {t("settings.star.open")}
            </Button>
            {!claim && (
              <Button type="button" size="sm" disabled={loading} onClick={() => void claimPet()}>
                {loading ? <Loader2 className="size-4 animate-spin" aria-hidden /> : <PawPrint className="size-4" aria-hidden />}
                {loading ? t("settings.star.claiming") : t("settings.star.claim")}
              </Button>
            )}
          </div>

          <p className="text-[11px] leading-5 text-muted-foreground">{t("settings.star.disclaimer")}</p>
          {error && <p className="text-xs text-destructive" role="alert">{error}</p>}
        </CardContent>
      </Card>
    </section>
  );
}
