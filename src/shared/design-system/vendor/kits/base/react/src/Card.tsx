"use client";
import { type ComponentPropsWithRef, type ReactNode } from "react";
import { ControlSizeReactContext } from "./control-size-context";
import { Icon, type IconGlyph } from "./Icon";
import { Image, type ImageAsset } from "./Image";
import { LoadingIndicator } from "./LoadingIndicator";
import { card, CARD_RATIO_VALUES, type CardActionsAlign, type CardMediaFit, type CardMediaPosition, type CardMediaRatio, type CardMediaSpan, type CardOrientation, type CardPadding, type CardTone, type CardVariant } from "../../src/card.variants";
export interface CardProps extends Omit<ComponentPropsWithRef<"div">, "title" | "children" | "className"> {
  /** Edge treatment. Defaults to `outline`. */
  variant?: CardVariant;
  /** Lift the Card onto the raised elevation level. */
  raised?: boolean;
  /** Retain the Card content while announcing background work. */
  busy?: boolean;
  /** Text announced while `busy`, naming what is loading. Defaults to `Loading card content`. */
  busyLabel?: string;
  /** Hides the busy text visually while keeping it announced to assistive technology. */
  busyLabelHidden?: boolean;
  /**
   * What the Card means: the shared tone vocabulary (ADR 0026), each on its
   * Feedback Role's surface and paired readable foreground. Defaults to
   * `neutral`.
   */
  tone?: CardTone;
  /** Density-owned inset applied to every section. Defaults to `md`. */
  padding?: CardPadding;
  /** Main-axis alignment for footer actions. Defaults to `end`. */
  actionsAlign?: CardActionsAlign;
  /** Media/content arrangement. Defaults to `vertical`. */
  orientation?: CardOrientation;
  /** How media fills its ratio-bound region without distortion. Defaults to `cover`. */
  fit?: CardMediaFit;
  /** Focal position retained when covered media crops. Defaults to `center`. */
  position?: CardMediaPosition;
  /** Aspect ratio of the media region. Defaults to `16/9`. */
  ratio?: CardMediaRatio;
  /** Media width or layering treatment. Defaults to `two-fifths`. */
  span?: CardMediaSpan;
  /** Header title, rendered when no `header` content is given. */
  title?: string;
  /** Decorative glyph rendered beside the title through the DS Icon contract. */
  icon?: IconGlyph;
  /** Supporting line under the title. */
  description?: string;
  /** Full control over the header. Replaces `icon`, `title`, `description`, and `headerActions`. */
  header?: ReactNode;
  /** Optional action controls rendered at the trailing edge of the standard Card header. */
  headerActions?: ReactNode;
  /** Caller-owned media rendered as a vertical band, horizontal lead, or background. */
  media?: ReactNode;
  /**
   * The media as an image the app's pipeline produced, rendered through the Base Image inside the
   * media region with the Card's `fit` and `position`; ignored when a `media` content is given.
   */
  image?: ImageAsset;
  /** The `image` is the page's Largest Contentful Paint: fetched eagerly at high priority. */
  priority?: boolean;
  /** Caller-owned actions or content rendered after the body. */
  footer?: ReactNode;
  /** Extra classes merged onto the canonical surface. */
  className?: string;
  /** The Card body, rendered between the header and the footer. */
  children?: ReactNode;
}
export function Card({ variant = "outline", raised = false, busy = false, busyLabel = "Loading card content", busyLabelHidden = false, tone = "neutral", padding = "md", actionsAlign = "end", orientation = "vertical", fit = "cover", position = "center", ratio = "16/9", span = "two-fifths", title, icon, description, header, headerActions, media, image, priority = false, footer, className, children, ...rest }: CardProps) {
  const slots = card({ variant, raised, tone, padding, actionsAlign, orientation, fit, position, ratio, span });
  const hasMediaSlot = media !== undefined && media !== null && media !== false;
  const hasHeaderSlot = header !== undefined && header !== null && header !== false;
  const hasHeaderActionsSlot = headerActions !== undefined && headerActions !== null && headerActions !== false;
  const hasFooterSlot = footer !== undefined && footer !== null && footer !== false;
  const hasMedia = hasMediaSlot || Boolean(image);
  const hasHeader = hasHeaderSlot || hasHeaderActionsSlot || Boolean(icon ?? title ?? description);
  const headerCopy = <>
    {icon ? <div data-card-title-row className={slots.titleRow()}><Icon icon={icon} size="text" aria-hidden="true" className={slots.icon()} />{title && <p data-card-title className={slots.title()}>{title}</p>}</div>
      : title && <p data-card-title className={slots.title()}>{title}</p>}
    {description && <p data-card-description className={slots.description()}>{description}</p>}
  </>;
  const sections = <>
    {hasHeader && <div data-card-header className={slots.header()}>{hasHeaderSlot ? header : hasHeaderActionsSlot ? <div className={slots.headerRow()}><div className={slots.headerMeta()}>{headerCopy}</div><div data-card-header-actions className={slots.headerActions()}>{headerActions}</div></div> : headerCopy}</div>}
    <div data-card-body className={slots.body()}>
      {busy && <LoadingIndicator label={busyLabel} labelHidden={busyLabelHidden} size="sm" className="mb-[var(--reddb-spatial-gap-sm)]" data-card-busy />}{children}
    </div>
    {hasFooterSlot && <div data-card-footer className={slots.footer()}>{footer}</div>}
  </>;
  const region = <div data-card-media data-card-media-fit={fit} data-card-media-position={position} data-card-media-ratio={ratio} data-card-media-span={span} className={slots.media()}>
    {hasMediaSlot ? media : (image && <Image {...image} ratio={image.ratio ?? (ratio === "auto" ? undefined : CARD_RATIO_VALUES[ratio])} fit={fit} position={position} priority={priority} className="size-full" />)}
    {span === "background" && <span data-background-media-scrim="strong" aria-hidden="true" className="pointer-events-none absolute inset-0 bg-background/80" />}
  </div>;
  const content = <div data-card-content className={slots.content()}>{sections}</div>;
  return <ControlSizeReactContext.Provider value="sm"><div {...rest} data-card data-raised={raised || undefined} data-tone={tone} data-card-orientation={orientation} aria-busy={busy || undefined} className={slots.root({ class: className })}>
    {hasMedia ? span === "background" ? <>{region}{content}</> : <div data-card-layout className={slots.layout()}>{region}{content}</div> : sections}
  </div></ControlSizeReactContext.Provider>;
}
