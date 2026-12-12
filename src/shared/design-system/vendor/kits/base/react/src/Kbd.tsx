import { Fragment, type ComponentPropsWithRef } from "react";
import { kbd, kbdChord, type KbdSize } from "../../src/kbd.variants";

export interface KbdProps extends ComponentPropsWithRef<"kbd"> {
  /** Ordered keys in a chord; children replace them with one custom key cap. */
  keys?: readonly string[];
  /** Decorative separator, hidden from assistive technology. */
  separator?: string;
  /** Key cap size; follows surrounding type rather than Density. */
  size?: KbdSize;
}
export function Kbd({ keys = [], separator = "+", size = "md", className, children, ...rest }: KbdProps) {
  const chord = kbdChord();
  if (children !== undefined && children !== null) return <kbd {...rest} data-kbd className={kbd({ size, class: className })}>{children}</kbd>;
  return <kbd {...rest} data-kbd className={chord.root()}>{keys.map((key, index) => <Fragment key={index}>
    {index > 0 && <span aria-hidden="true" className={chord.separator()}>{separator}</span>}<kbd className={kbd({ size, class: className })}>{key}</kbd>
  </Fragment>)}</kbd>;
}
