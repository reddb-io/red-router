import type { ComponentPropsWithRef, ReactNode } from "react";
import type { Tone } from "../../src/tone";
import { alert } from "../../src/alert.variants";
import { feedbackTone, feedbackAnnouncement } from "../../src/core/feedback";
export interface AlertProps extends Omit<ComponentPropsWithRef<"div">, "role" | "title" | "children"> {
  /** What the message means: the shared tone vocabulary (ADR 0026). Defaults to `neutral`. */
  tone?: Tone;
  /** Optional visible heading; this is message content, not the native title tooltip. */
  title?: string;
  /** Extra classes, merged over the canonical tone appearance. */
  className?: string;
  /**
   * The message body, rendered below the optional `title`. Nothing is rendered for it when
   * omitted.
   */
  children?: ReactNode;
}
export function Alert({ tone, title, className, children, ...rest }: AlertProps) {
  const resolvedTone = feedbackTone(tone);
  const hasBody = children !== undefined && children !== null && children !== false;
  return <div {...rest} role={feedbackAnnouncement(resolvedTone)} data-tone={resolvedTone} className={alert({ tone: resolvedTone, class: className })}>
    {title && <p className="font-medium">{title}</p>}
    {hasBody && <div className={title ? "mt-[var(--reddb-spatial-gap-sm)]" : undefined}>{children}</div>}
  </div>;
}
