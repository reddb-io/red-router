"use client";
import { useId, useRef, useState, type ComponentPropsWithRef, type ReactElement, type ReactNode } from "react";
import { Tooltip as Managed } from "@base-ui/react/tooltip";
import type { TooltipContract } from "../../src/core/contracts/tooltip";
import { button } from "../../src/button.variants";
import { tooltip } from "../../src/tooltip.variants";
import { usePortalAppearance } from "./state";
import { floatingLayer } from "../../src/popover.variants";
export interface TooltipProps extends TooltipContract, Omit<ComponentPropsWithRef<"button">, keyof TooltipContract | "aria-describedby" | "aria-label" | "type" | "children"> {
  /** Content of the default named trigger. */
  children?: ReactNode;
  /** Render one focusable native trigger and spread its props. */
  child?: (context: { props: Record<string, unknown> }) => ReactNode;
  /** Extra trigger classes. */
  className?: string;
}
export function Tooltip({ label, content, children, child, className, disabled, ...rest }: TooltipProps) {
  const id = useId(), anchor = useRef<HTMLButtonElement>(null), [open, setOpen] = useState(false), portal = usePortalAppearance(anchor, open);
  return <span data-tooltip-root className="relative inline-flex w-[var(--reddb-composition-tooltip-width,auto)]"><Managed.Provider delay={0}><Managed.Root open={open} onOpenChange={setOpen} disabled={Boolean(disabled)}>
    <Managed.Trigger {...rest} aria-label={label} aria-describedby={open ? `${id}-description` : undefined} ref={anchor} delay={0} disabled={Boolean(disabled)} data-tooltip-trigger
      render={child ? props => child({ props: { ...props } }) as ReactElement : <button type="button" disabled={disabled} aria-label={label} className={button({ variant: "ghost", size: "sm", class: className })} />}>{children ?? label}</Managed.Trigger>
    <Managed.Portal container={portal.container}><Managed.Positioner className={floatingLayer({ layer: "tooltip" })} {...portal.attributes} side="top" align="center" sideOffset={8} collisionPadding={8}>
      <Managed.Popup id={`${id}-description`} role="tooltip" data-tooltip-surface className={tooltip()}>{content}</Managed.Popup>
    </Managed.Positioner></Managed.Portal>
  </Managed.Root></Managed.Provider></span>;
}
