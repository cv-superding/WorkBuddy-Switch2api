import type { ReactNode } from "react";
import type { LucideIcon } from "lucide-react";

import { CardContent } from "@/components/ui/card";

export function StatMetrics({ children }: { children: ReactNode }) {
  return (
    <CardContent className="grid min-w-0 grid-cols-1 divide-y divide-border/60 p-0 sm:grid-cols-4 sm:divide-x sm:divide-y-0 sm:py-5 short-window:py-2">
      {children}
    </CardContent>
  );
}

export function StatMetric({ icon: Icon, label, value }: {
  icon: LucideIcon;
  label: string;
  value: string;
}) {
  return (
    <div className="flex min-w-0 flex-col items-center justify-center px-4 py-5 text-center sm:py-3 short-window:px-2 short-window:py-1">
      <div className="flex max-w-full items-center justify-center gap-2 text-[13px] font-medium leading-5 text-muted-foreground short-window:gap-1.5">
        <Icon className="size-4 shrink-0 stroke-[1.75]" aria-hidden />
        <span className="truncate" title={label}>{label}</span>
      </div>
      <div
        className="mt-3 max-w-full truncate text-[26px] font-semibold leading-8 tracking-[-0.025em] text-foreground tabular-nums short-window:mt-1 short-window:text-[22px] short-window:leading-7"
        style={{ fontFamily: '"Bricolage Grotesque Variable", "SF Pro Display", ui-sans-serif, sans-serif' }}
        title={value}
      >
        {value}
      </div>
    </div>
  );
}
