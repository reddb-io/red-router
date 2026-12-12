import type { ComponentPropsWithRef } from "react";
import { divider, type DividerOrientation } from "../../src/divider.variants";

export interface DividerProps extends Omit<ComponentPropsWithRef<"div">, "role" | "children"> {
  /** Visual and semantic orientation. */
  orientation?: DividerOrientation;
}
export function Divider({ orientation = "horizontal", className, ...rest }: DividerProps) {
  return <div {...rest} data-divider role="separator" aria-orientation={orientation} className={divider({ orientation, class: className })} />;
}
