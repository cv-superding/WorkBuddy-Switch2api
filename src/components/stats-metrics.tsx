import type { ReactNode } from "react";
import type { LucideIcon } from "lucide-react";

import { CardContent } from "@/components/ui/card";

export function StatMetrics({ children }: { children: ReactNode }) {
  return (
    <CardContent className="stats-metrics min-w-0 p-0 sm:py-5 short-window:py-2">
      <div className="stats-metrics-grid">{children}</div>
    </CardContent>
  );
}

export function StatMetric({ icon: Icon, label, value }: {
  icon: LucideIcon;
  label: string;
  value: ReactNode;
}) {
  return (
    <div className="stat-metric flex min-w-0 flex-col items-center justify-center px-4 py-5 text-center sm:py-3 short-window:px-2 short-window:py-1">
      <div className="flex max-w-full items-center justify-center gap-2 text-[13px] font-medium leading-5 text-muted-foreground short-window:gap-1.5">
        <Icon className="size-4 shrink-0 stroke-[1.75]" aria-hidden />
        <span className="truncate" title={label}>{label}</span>
      </div>
      <div
        className="stat-metric-value mt-3 max-w-full font-semibold leading-8 tracking-[-0.025em] text-foreground tabular-nums short-window:mt-1 short-window:leading-7"
        style={{ fontFamily: '"Bricolage Grotesque Variable", "SF Pro Display", ui-sans-serif, sans-serif' }}
        title={typeof value === "string" ? value : undefined}
      >
        {value}
      </div>
    </div>
  );
}
