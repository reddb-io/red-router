"use client";
import { type ComponentPropsWithRef, type ForwardRefExoticComponent, type RefAttributes, type SVGAttributes } from "react";
import { iconColor, iconDimension, type BuiltinIconName, type IconColor, type IconSize } from "../../src/core/icon";
export { ICON_SIZES, ICON_COLORS, type IconSize, type IconColor } from "../../src/core/icon";
/** Structural Lucide seam, so unused optional peers are not needed by a consumer type-check. */
export interface IconGlyphProps extends SVGAttributes<SVGSVGElement>, RefAttributes<SVGSVGElement> {
  /** Requested glyph size, owned by the DS wrapper at render time. */
  size?: string | number;
  /** Lucide's retained native stroke option. */
  absoluteStrokeWidth?: boolean;
  /** Keep stroke width independent of SVG scaling. */
  nonScalingStroke?: boolean;
}
export type IconGlyph = ForwardRefExoticComponent<IconGlyphProps>;
export interface IconProps extends Omit<ComponentPropsWithRef<"svg">, "color" | "height" | "stroke" | "strokeWidth" | "width"> {
  /** Consumer-supplied Lucide glyph, or a built-in glyph without the optional icon package. */
  icon: IconGlyph | BuiltinIconName;
  /** Density-responsive DS size for a glyph alone in a control, or `text` to follow the label it sits beside (ADR 0054). */
  size?: IconSize;
  /** Semantic Theme ink role; `current` (the default, ADR 0054) follows the surrounding ink. */
  color?: IconColor;
}
export function Icon({ icon: Glyph, size = "md", color = "current", className, ...rest }: IconProps) {
  const dimension = iconDimension(size);
  const resolvedColor = iconColor(color);
  if (typeof Glyph !== "string") return <Glyph {...rest} data-icon size={dimension} color={resolvedColor} strokeWidth={2} className={className} />;
  /*! @license Built-in icon geometry: Copyright (c) 2026 Lucide Icons and Contributors.
   * Permission to use, copy, modify, and/or distribute this software for any
   * purpose with or without fee is hereby granted, provided that the above
   * copyright notice and this permission notice appear in all copies.
   * THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
   * WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
   * MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
   * ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
   * WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
   * ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
   * OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
   */
  return <svg {...rest} data-icon width={dimension} height={dimension} viewBox="0 0 24 24" fill="none" stroke={resolvedColor} strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" className={className}>
    {Glyph === "eye" ? <><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" /><circle cx="12" cy="12" r="3" /></> : Glyph === "mic" ? <><rect x="9" y="2" width="6" height="12" rx="3" /><path d="M5 10a7 7 0 0 0 14 0M12 17v5M8 22h8" /></> : Glyph === "chevron-down" ? <path d="m6 9 6 6 6-6" /> : Glyph === "maximize" ? <><path d="M15 3h6v6" /><path d="m21 3-7 7" /><path d="m3 21 7-7" /><path d="M9 21H3v-6" /></> : Glyph === "restore" ? <><path d="M14 10 21 3" /><path d="M20 10h-6V4" /><path d="m3 21 7-7" /><path d="M4 14h6v6" /></> : Glyph === "x" ? <><path d="M18 6 6 18" /><path d="m6 6 12 12" /></> : Glyph === "pencil" ? <path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z" /> : Glyph === "check" ? <path d="M20 6 9 17l-5-5" /> : Glyph === "copy" ? <><rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" /></> : Glyph === "trash" ? <><path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2" /></> : Glyph === "plus" ? <><path d="M5 12h14" /><path d="M12 5v14" /></> : Glyph === "refresh" ? <><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" /></> : Glyph === "external-link" ? <><path d="M15 3h6v6" /><path d="M10 14 21 3" /><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" /></> : <><path d="M4 5h16" /><path d="M4 12h16" /><path d="M4 19h16" /></>}
  </svg>;
}
