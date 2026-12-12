import { type ComponentPropsWithRef, type CSSProperties } from "react";
import { skeleton } from "../../src/skeleton.variants";
import type { SkeletonContract } from "../../src/core/contracts/skeleton";
import { skeletonGeometry, skeletonSvgMarkup } from "../../src/core/skeleton";

export interface SkeletonProps extends SkeletonContract, Omit<ComponentPropsWithRef<"div">, "children"> {}
export function Skeleton({ shape = "text", label, rows = 5, columns = 4, animated = true, style, className, ...rest }: SkeletonProps) {
  const geometry = skeletonGeometry(shape, rows, columns);
  return <div {...rest} data-skeleton data-shape={shape} className={skeleton({ shape, animated, class: className })} style={{ gridTemplateRows: geometry?.tracks, ...style } as CSSProperties}
    role={label ? "status" : undefined} aria-label={label} aria-live={label ? "polite" : undefined}
    aria-busy={label ? "true" : undefined} aria-hidden={label ? undefined : "true"}>
    {geometry && <svg data-skeleton-svg viewBox={`0 0 ${geometry.width} ${geometry.height}`} preserveAspectRatio={shape === "pie" || shape === "donut" || shape === "radial" ? "xMidYMid meet" : "none"} aria-hidden="true" focusable="false" className="absolute inset-0 block h-full w-full" dangerouslySetInnerHTML={{ __html: skeletonSvgMarkup(geometry) }} />}
  </div>;
}
