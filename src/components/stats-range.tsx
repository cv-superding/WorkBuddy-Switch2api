import { CalendarDays } from "lucide-react";

import { t } from "@/lib/i18n";
import { RANGE_OPTIONS, type DateBounds, type RangeKey } from "@/lib/stats-range";

export function StatsDateRange({ bounds }: { bounds: DateBounds }) {
  const { start, end } = bounds;
  return (
    <span className="inline-flex items-center gap-1.5 whitespace-nowrap text-xs font-normal text-muted-foreground tabular-nums" aria-live="polite" aria-atomic="true">
      <CalendarDays className="size-3.5" aria-hidden />
      <time dateTime={start}>{start}</time>
      {start !== end && <> – <time dateTime={end}>{end}</time></>}
    </span>
  );
}

export function StatsRangePicker({ value, onChange, label }: {
  value: RangeKey;
  onChange: (range: RangeKey) => void;
  label: string;
}) {
  return (
    <div role="group" aria-label={label} className="flex max-w-full flex-wrap gap-1 rounded-lg bg-muted p-1">
      {RANGE_OPTIONS.map((option) => (
        <button
          key={option.key}
          type="button"
          aria-pressed={value === option.key}
          onClick={() => onChange(option.key)}
          className="rounded-md px-2.5 py-1.5 text-xs text-muted-foreground transition-colors outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring aria-pressed:bg-card aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-sm"
        >
          {t(option.label)}
        </button>
      ))}
    </div>
  );
}
