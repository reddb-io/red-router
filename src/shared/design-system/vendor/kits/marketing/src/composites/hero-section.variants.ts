import { tv, type VariantProps } from "tailwind-variants";
import { typeRoleMerge } from "@reddb-io/design-system/base/recipes";

/**
 * Token-only appearance for the canonical marketing hero story.
 *
 * The section owns its inset and the rhythm between its parts (ADR 0024); the
 * headline, lede and captions take the Theme's type roles (ADR 0025), so the
 * Marketing Theme's display role does the enlarging, against the section's
 * own width rather than the window's (ADR 0021).
 */
export const heroSection = tv({
  slots: {
    root: "@container/hero-section w-full py-[var(--reddb-spatial-section-inset)]",
    content: "mx-auto max-w-4xl text-center",
    eyebrow: "m-0 text-primary-text",
    headline: "m-0",
    lede: "m-0 text-ink-muted",
    actions: "flex flex-wrap items-center justify-center gap-[var(--reddb-spatial-gap-md)]",
    trust: "m-0",
  },
}, typeRoleMerge);

export type HeroSectionVariants = VariantProps<typeof heroSection>;
