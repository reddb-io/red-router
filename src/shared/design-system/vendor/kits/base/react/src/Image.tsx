import type { ComponentPropsWithRef } from "react";
import { assertImageContract, image, imageRatio, type ImageAsset, type ImageFit, type ImagePosition } from "../../src/image.variants";
export type { ImageAsset, ImageSource, ImageFit, ImagePosition } from "../../src/image.variants";
export interface ImageProps extends ImageAsset, Omit<ComponentPropsWithRef<"img">, "alt" | "decoding" | "fetchPriority" | "height" | "loading" | "sizes" | "src" | "srcSet" | "style" | "width"> {
  /** Largest Contentful Paint candidate: eager loading, high fetch priority and synchronous decode. */
  priority?: boolean;
  /** Override the loading strategy priority implies. */
  loading?: "lazy" | "eager";
  /** How the image fills its reserved box. */
  fit?: ImageFit;
  /** Focal point preserved when cropping. */
  position?: ImagePosition;
}
export function Image({ src, alt, decorative = false, width, height, ratio, srcset, sizes, sources = [], priority = false, loading, fit = "cover", position = "center", className, ...rest }: ImageProps) {
  assertImageContract({ alt, decorative, width, height, ratio });
  const img = <img {...rest} src={src} alt={decorative ? "" : alt} width={width} height={height} srcSet={srcset} sizes={sizes}
    loading={loading ?? (priority ? "eager" : "lazy")} decoding={priority ? "sync" : "async"} fetchPriority={priority ? "high" : undefined}
    style={{ aspectRatio: String(imageRatio({ width, height, ratio })) }} data-image data-image-priority={priority || undefined} className={image({ fit, position, class: className })} />;
  return sources.length ? <picture data-image-picture className="contents">
    {sources.map(source => <source key={source.srcset} srcSet={source.srcset} type={source.type} media={source.media} sizes={source.sizes ?? sizes} />)}{img}
  </picture> : img;
}
