import type { ComponentPropsWithRef } from "react";
import { loadingIndicator, type LoadingIndicatorSize } from "../../src/loading-indicator.variants";

export interface LoadingIndicatorProps extends ComponentPropsWithRef<"div"> {
  /** What is being waited for. */
  label?: string;
  /** Spinner and label size: `sm`, `md` (the default) or `lg`. Beside its label the spinner follows the label's type role; with the label hidden it keeps the Density Icon size (ADR 0054). */
  size?: LoadingIndicatorSize;
  /** Hide the sentence visually while retaining its announcement. */
  labelHidden?: boolean;
}
export function LoadingIndicator({ label = "Loading…", size = "md", labelHidden = false, className, ...rest }: LoadingIndicatorProps) {
  const slots = loadingIndicator({ size, labelHidden });
  return <div {...rest} data-loading-indicator className={slots.root({ class: className })} role="status" aria-live="polite" aria-busy="true">
    <svg className={slots.spinner()} viewBox="0 0 24 24" aria-hidden="true">
      <circle className={slots.track()} cx="12" cy="12" r="9" strokeWidth="3" />
      <path className={slots.head()} d="M21 12a9 9 0 0 0-9-9" strokeWidth="3" strokeLinecap="round" />
    </svg><span className={slots.label()}>{label}</span>
  </div>;
}
