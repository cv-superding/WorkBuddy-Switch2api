import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { cn } from "@/lib/utils";
import { usePrivacyOverlay, type PrivacyOverlayProps } from "@/lib/privacy-overlay";

function TooltipProvider({ delayDuration = 0, ...props }: React.ComponentProps<typeof TooltipPrimitive.Provider>) {
  return <TooltipPrimitive.Provider data-slot="tooltip-provider" delayDuration={delayDuration} {...props} />;
}

function Tooltip({ open, defaultOpen, onOpenChange, privacySafe, ...props
}: React.ComponentProps<typeof TooltipPrimitive.Root> & Pick<PrivacyOverlayProps, "privacySafe">) {
  const visibility = usePrivacyOverlay({ open, defaultOpen, onOpenChange, privacySafe });
  return <TooltipPrimitive.Root data-slot="tooltip" {...props} {...visibility} />;
}

function TooltipTrigger({ ...props }: React.ComponentProps<typeof TooltipPrimitive.Trigger>) {
  return <TooltipPrimitive.Trigger data-slot="tooltip-trigger" {...props} />;
}

function TooltipContent({ className, sideOffset = 4, ...props }: React.ComponentProps<typeof TooltipPrimitive.Content>) {
  return (
    <TooltipPrimitive.Portal>
      <TooltipPrimitive.Content
        data-slot="tooltip-content"
        sideOffset={sideOffset}
        className={cn(
          "z-50 w-fit rounded-md bg-popover px-3 py-2 text-xs leading-5 text-popover-foreground shadow-lg ring-1 ring-black/5",
          className,
        )}
        {...props}
      />
    </TooltipPrimitive.Portal>
  );
}

export { Tooltip, TooltipTrigger, TooltipContent, TooltipProvider };
