"use client";
import { useRef, type ReactNode } from "react";
import { Toolbar } from "@base-ui/react/toolbar";
import { Menu as Managed } from "@base-ui/react/menu";
import { Button } from "./Button";
import { Icon, type IconGlyph } from "./Icon";
import { Kbd } from "./Kbd";
import { dropdownMenuGroups, dropdownMenuItems, type DropdownMenuEntry as PortableEntry, type DropdownMenuItem as PortableItem } from "../../src/core/dropdown-menu";
import { dropdownMenu, type DropdownMenuSize } from "../../src/dropdown-menu.variants";
import type { ButtonVariant } from "../../src/button.variants";
import { popover } from "../../src/popover.variants";
import { usePortalAppearance, useValue } from "./state";
import { useControlSizeContext } from "./control-size-context";
import { resolveControlSize } from "../../src/core/control-size";
import { floatingLayer } from "../../src/popover.variants";
export type DropdownMenuEntry = PortableEntry<IconGlyph>;
export type DropdownMenuItem = PortableItem<IconGlyph>;
type Side = "top" | "right" | "bottom" | "left";
type Align = "start" | "center" | "end";
export interface DropdownMenuProps {
  /** Accessible and fallback visible name of the canonical trigger. */
  triggerLabel: string;
  /** Accessible name of the opened menu surface. */
  contentLabel: string;
  /** Ordered rows and named or unnamed groups. */
  items?: readonly DropdownMenuEntry[];
  /** Controlled open state. */
  open?: boolean;
  /** Reports requested open-state changes. */
  onOpenChange?: (open: boolean) => void;
  /** Emphasis of the trigger Button. */
  variant?: ButtonVariant;
  /** Trigger and menu-row size on the Density scale. */
  size?: DropdownMenuSize;
  /** Preferred trigger side, flipped when necessary to remain in view. */
  side?: Side;
  /** Preferred alignment along the selected side. */
  align?: Align;
  /** Distance in pixels between trigger and menu. */
  sideOffset?: number;
  /** Safe viewport collision inset in pixels. */
  collisionPadding?: number;
  /** Custom trigger content named by triggerLabel. */
  trigger?: ReactNode;
  /** Includes the menu trigger in an enclosing toolbar’s arrow-key navigation. */
  toolbarItem?: boolean;
  /** Additional menu surface classes. */
  className?: string;
}
export function DropdownMenu(props: DropdownMenuProps) {
  const { triggerLabel, contentLabel, items = [], open = false, onOpenChange, variant = "secondary", size: ownSize, side = "bottom", align = "start", sideOffset = 8, collisionPadding = 8, trigger, toolbarItem = false, className } = props;
  const resolvedSize = resolveControlSize(ownSize, useControlSizeContext());
  const [active, setActive] = useValue(props.open, open, onOpenChange), anchor = useRef<HTMLButtonElement>(null), portal = usePortalAppearance(anchor, active);
  const groups = dropdownMenuGroups(items), hasIcons = dropdownMenuItems(items).some(item => item.icon !== undefined), slots = dropdownMenu({ size: resolvedSize });
  const row = (item: DropdownMenuItem) => <>{hasIcons && <span data-menu-item-icon aria-hidden="true" className={slots.icon()}>{item.icon && <Icon icon={item.icon} size="text" aria-hidden="true" />}</span>}<span className={slots.label()}>{item.label}</span>{item.shortcut !== undefined && <span className={slots.shortcut()}><Kbd keys={item.shortcut} size="sm" /></span>}</>;
  const button = <Button variant={variant} size={resolvedSize} />;
  return <Managed.Root open={active} onOpenChange={setActive} loopFocus>
    <Managed.Trigger ref={anchor} render={toolbarItem ? <Toolbar.Button render={button} /> : button} data-dropdown-menu-trigger aria-label={triggerLabel}>{trigger ?? triggerLabel}</Managed.Trigger>
    <Managed.Portal container={portal.container}><Managed.Positioner className={floatingLayer()} {...portal.attributes} side={side} align={align} sideOffset={sideOffset} collisionPadding={collisionPadding}>
      <Managed.Popup data-dropdown-menu-surface data-collision-padding={collisionPadding} aria-label={contentLabel} className={popover({ class: slots.content({ class: className }) })}>
        {groups.map((group, index) => <div key={index}>
          {index > 0 && <Managed.Separator className={slots.separator()} data-dropdown-menu-separator />}
          <Managed.Group className={slots.group()}>{group.heading !== undefined && <Managed.GroupLabel className={slots.heading()} data-dropdown-menu-group-heading>{group.heading}</Managed.GroupLabel>}
            {group.items.map(item => <Managed.Item key={item.id} disabled={item.disabled} label={item.label} onClick={() => item.onselect?.()} className={slots.item()} render={item.href !== undefined ? <a href={item.href} /> : undefined}>{row(item)}</Managed.Item>)}
          </Managed.Group>
        </div>)}
      </Managed.Popup>
    </Managed.Positioner></Managed.Portal>
  </Managed.Root>;
}
