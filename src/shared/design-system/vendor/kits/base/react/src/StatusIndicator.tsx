import type { ComponentPropsWithRef } from "react";
import { statusIndicator } from "../../src/status-indicator.variants";
import type { Tone } from "../../src/tone";

export interface StatusIndicatorProps extends ComponentPropsWithRef<"span"> {
  /** Status text that carries meaning independently of color. */
  label: string;
  /** Shared semantic meaning; neutral when omitted. */
  tone?: Tone;
  /** Show the label beside the mark; otherwise retain it as screen-reader text. */
  showLabel?: boolean;
}
export function StatusIndicator({ label, tone, showLabel = true, className, ...rest }: StatusIndicatorProps) {
  const resolvedTone = tone ?? "neutral";
  const slots = statusIndicator({ tone: resolvedTone, labelled: showLabel });
  return <span {...rest} data-status-indicator data-tone={resolvedTone} data-status={resolvedTone} className={slots.root({ class: className })}>
    <span data-status-mark aria-hidden="true" className={slots.mark()} /><span data-status-label className={slots.label()}>{label}</span>
  </span>;
}
