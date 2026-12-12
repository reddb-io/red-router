"use client";
import type { ComponentPropsWithRef, ReactNode, Ref } from "react";
import { useAccessibleControl } from "./use-accessible-control";
import { useControlSizeContext } from "./control-size-context";
import { resolveControlSize } from "../../src/core/control-size";
import type { BuiltinIconName } from "../../src/core/icon";
import { safeRel } from "../../src/core/link";
import { button, buttonSpinner, type ButtonSize, type ButtonTone, type ButtonVariant } from "../../src/button.variants";

interface ButtonAppearance {
  /** Emphasis; secondary is the default. */
  variant?: ButtonVariant;
  /** Shared semantic meaning; neutral is the default. */
  tone?: ButtonTone;
  /** Density-responsive control step. Inherits enclosing Card/Toolbar size (`sm`), or defaults to `md`. */
  size?: ButtonSize;
  /** Optional built-in leading icon rendered at the label's glyph scale (hidden while `loading`). */
  icon?: BuiltinIconName;
  /** Keep the label, add a spinner and prevent activation. */
  loading?: boolean;
  /** Fill the available inline space. */
  block?: boolean;
  /** Prevent native button or link activation. */
  disabled?: boolean;
  /** Visible label or accessible icon content. */
  children?: ReactNode;
}
export type ButtonProps = ButtonAppearance & (
  | (Omit<ComponentPropsWithRef<"button">, keyof ButtonAppearance> & { href?: never })
  | (Omit<ComponentPropsWithRef<"a">, keyof ButtonAppearance> & { href: string })
);

function renderBuiltinGlyph(icon: BuiltinIconName) {
  return (
    <svg
      data-button-icon=""
      className="size-[var(--reddb-glyph-size)] shrink-0"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {icon === "pencil" ? <path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z" /> : icon === "check" ? <path d="M20 6 9 17l-5-5" /> : icon === "copy" ? <><rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" /></> : icon === "trash" ? <><path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2" /></> : icon === "plus" ? <><path d="M5 12h14" /><path d="M12 5v14" /></> : icon === "refresh" ? <><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" /></> : icon === "external-link" ? <><path d="M15 3h6v6" /><path d="M10 14 21 3" /><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" /></> : icon === "eye" ? <><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" /><circle cx="12" cy="12" r="3" /></> : icon === "mic" ? <><rect x="9" y="2" width="6" height="12" rx="3" /><path d="M5 10a7 7 0 0 0 14 0M12 17v5M8 22h8" /></> : icon === "chevron-down" ? <path d="m6 9 6 6 6-6" /> : icon === "maximize" ? <><path d="M15 3h6v6" /><path d="m21 3-7 7" /><path d="m3 21 7-7" /><path d="M9 21H3v-6" /></> : icon === "restore" ? <><path d="M14 10 21 3" /><path d="M20 10h-6V4" /><path d="m3 21 7-7" /><path d="M4 14h6v6" /></> : icon === "x" ? <><path d="M18 6 6 18" /><path d="m6 6 12 12" /></> : <><path d="M4 5h16" /><path d="M4 12h16" /><path d="M4 19h16" /></>}
    </svg>
  );
}

/** A native button or link using the canonical Button appearance recipe. */
export function Button({ variant = "secondary", tone, size, icon, loading = false, block = false, disabled = false, children, className, ref, ...rest }: ButtonProps) {
  const element = useAccessibleControl<HTMLButtonElement | HTMLAnchorElement>("Button", ref as Ref<HTMLButtonElement | HTMLAnchorElement>, true);
  const groupSize = useControlSizeContext();
  const resolvedSize = resolveControlSize(size, groupSize);
  const inert = disabled || loading;
  const spinner = buttonSpinner({ size: resolvedSize });
  const content = <>{loading ? <svg className={spinner.root()} viewBox="0 0 24 24" aria-hidden="true">
    <circle className={spinner.track()} cx="12" cy="12" r="9" strokeWidth="3" />
    <path className={spinner.head()} d="M21 12a9 9 0 0 0-9-9" strokeWidth="3" strokeLinecap="round" />
  </svg> : icon ? renderBuiltinGlyph(icon) : null}{children}</>;
  if (rest.href !== undefined) {
    const { href, rel, target, ...anchor } = rest as ComponentPropsWithRef<"a">;
    return <a {...anchor} ref={element as Ref<HTMLAnchorElement>} href={inert ? undefined : href} target={target} rel={safeRel(target, rel)} tabIndex={inert ? -1 : anchor.tabIndex}
      onClick={inert ? undefined : anchor.onClick} aria-disabled={inert || undefined}
      aria-busy={loading || undefined} className={button({ variant, tone, size: resolvedSize, block, class: className })}>{content}</a>;
  }
  const native = rest as ComponentPropsWithRef<"button">;
  return <button {...native} ref={element as Ref<HTMLButtonElement>} type={native.type ?? "button"} disabled={inert}
    aria-busy={loading || undefined} className={button({ variant, tone, size: resolvedSize, block, class: className })}>{content}</button>;
}
