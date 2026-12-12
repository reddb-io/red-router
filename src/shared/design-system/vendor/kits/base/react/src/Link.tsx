import type { ComponentPropsWithRef, ReactNode } from "react";
import { safeRel } from "../../src/core/link";
import { link } from "../../src/link.variants";
export interface LinkProps extends Omit<ComponentPropsWithRef<"a">, "children" | "href"> {
  /** Destination of the link. Required: the element is always a native anchor. */
  href: string;
  /** Extra classes merged onto the canonical link appearance. */
  className?: string;
  /** The link text or content. */
  children?: ReactNode;
}
export function Link({ href, target, rel, className, children, ...rest }: LinkProps) {
  return <a {...rest} href={href} target={target} rel={safeRel(target, rel)} data-link className={link({ class: className })}>{children}</a>;
}
