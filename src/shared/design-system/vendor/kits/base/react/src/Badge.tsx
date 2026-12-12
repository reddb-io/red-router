import type { ComponentPropsWithRef, ReactNode } from "react";
import { badge, type BadgeVariant } from "../../src/badge.variants";
import type { Tone } from "../../src/tone";

export interface BadgeProps extends ComponentPropsWithRef<"span"> {
  /** Required status text; colour alone never carries meaning. */
  children: ReactNode;
  /** Shared semantic meaning. */
  tone?: Tone;
  /** Status emphasis, tinted by default. */
  variant?: BadgeVariant;
}
export function Badge({ tone = "neutral", variant = "tinted", className, ...rest }: BadgeProps) {
  return <span {...rest} data-badge data-tone={tone} data-variant={variant} className={badge({ tone, variant, class: className })} />;
}
