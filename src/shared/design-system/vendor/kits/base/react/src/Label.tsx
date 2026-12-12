import type { ComponentPropsWithRef } from "react";
import { label } from "../../src/label.variants";

export type LabelProps = ComponentPropsWithRef<"label">;
/** Native htmlFor association, including refs and form attributes. */
export function Label({ className, ...rest }: LabelProps) {
  return <label {...rest} className={label({ class: className })} />;
}
