import { useEffect, useState } from "react";
import { usePrivacyMode } from "@/stores/privacy";

export interface PrivacyOverlayProps {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  /** Only content audited to exclude names, credentials, paths and raw errors. */
  privacySafe?: boolean;
}

// Radix portals live outside the inert workspace. Close them through their Root
// rather than hiding portal DOM, which would leave modal scroll/focus locks.
export function usePrivacyOverlay({ open, defaultOpen, onOpenChange, privacySafe = false }: PrivacyOverlayProps) {
  const privacy = usePrivacyMode();
  const blocked = privacy && !privacySafe;
  const [internalOpen, setInternalOpen] = useState(defaultOpen ?? false);
  const current = open ?? internalOpen;
  useEffect(() => {
    if (!blocked) return;
    setInternalOpen(false);
    if (open) onOpenChange?.(false);
  }, [blocked, open, onOpenChange]);
  return {
    open: blocked ? false : current,
    onOpenChange(next: boolean) {
      if (blocked && next) return;
      setInternalOpen(next);
      onOpenChange?.(next);
    },
  };
}
