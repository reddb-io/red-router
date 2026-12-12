import type { ComponentPropsWithRef, ReactNode } from "react";
import { emptyState, type EmptyStateSize } from "../../src/empty-state.variants";
export interface EmptyStateProps extends Omit<ComponentPropsWithRef<"div">, "title" | "children"> {
  /** What is empty, in a few words. */
  title: string;
  /** Why it is empty, or what would fill it. */
  description?: string;
  /** A literal command, path, or key that would fill it. */
  hint?: string;
  /** Defaults to `md`. */
  size?: EmptyStateSize;
  /** Draw the dashed outline around the region. Defaults to true. */
  bordered?: boolean;
  /** An icon or illustration, rendered decoratively above the title. */
  media?: ReactNode;
  /** Caller-owned controls rendered after the explanation. */
  actions?: ReactNode;
  /** Extra classes merged over the root slot. */
  className?: string;
}
export function EmptyState({ title, description, hint, size = "md", bordered = true, media, actions, className, ...rest }: EmptyStateProps) {
  const slots = emptyState({ size, bordered });
  const hasMedia = media !== undefined && media !== null && media !== false;
  const hasActions = actions !== undefined && actions !== null && actions !== false;
  return <div {...rest} className={slots.root({ class: className })}>
    {hasMedia && <div className={slots.media()} aria-hidden="true">{media}</div>}
    <p className={slots.title()}>{title}</p>
    {description && <p className={slots.description()}>{description}</p>}
    {hint && <code className={slots.hint()}>{hint}</code>}
    {hasActions && <div className={slots.actions()}>{actions}</div>}
  </div>;
}
