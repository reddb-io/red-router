"use client";

import Icon from "@/shared/components/Icon";
import { navIcon } from "@/shared/icons/navIcons";
import { primitiveIcon } from "@/shared/icons/primitiveIcons";
import { cn } from "@/shared/utils/cn";
import { card, quietControl } from "@reddb-io/design-system/base/recipes";
import { listRow } from "@reddb-io/design-system/app/recipes";

// Root padding follows the DS density insets. The DS Card pads its header / body / footer
// slots; this Card keeps padding on the root so existing layouts that style the root as a
// flex/grid container keep their direct children.
const PADDINGS = {
  none: "p-0",
  xs: "p-[var(--reddb-spatial-inset-sm)]",
  sm: "p-[var(--reddb-spatial-inset-md)]",
  md: "p-[var(--reddb-spatial-inset-md)]",
  lg: "p-[var(--reddb-spatial-inset-lg)]",
};

interface CardProps extends Omit<React.HTMLAttributes<HTMLDivElement>, "title"> {
  children?: React.ReactNode;
  title?: React.ReactNode;
  subtitle?: React.ReactNode;
  icon?: string;
  action?: React.ReactNode;
  padding?: keyof typeof PADDINGS;
  hover?: boolean;
  elev?: boolean;
  className?: string;
}

export default function Card({
  children,
  title,
  subtitle,
  icon,
  action,
  padding = "md",
  hover = false,
  elev = false,
  className,
  ...props
}: CardProps) {
  const slots = card({ raised: elev });

  return (
    <div
      className={slots.root({
        class: [
          // The DS root is a flex column that clips its media; dashboard cards hold menus
          // and popovers, so they stay block-level and unclipped.
          "block overflow-visible",
          PADDINGS[padding] ?? PADDINGS.md,
          hover && "cursor-pointer hover:border-ink-muted",
          className,
        ],
      })}
      {...props}
    >
      {(title || action) && (
        <div className={slots.headerRow({ class: "mb-[var(--reddb-spatial-gap-lg)]" })}>
          <div className={slots.titleRow()}>
            {icon && (
              <Icon
                icon={primitiveIcon(icon) ?? navIcon(icon)}
                size="md"
                color="ink-muted"
                className={slots.icon()}
              />
            )}
            <div className={slots.headerMeta()}>
              {title && <h3 className={slots.title()}>{title}</h3>}
              {subtitle && <p className={slots.description()}>{subtitle}</p>}
            </div>
          </div>
          {action && <div className={slots.headerActions()}>{action}</div>}
        </div>
      )}
      {children}
    </div>
  );
}

interface CardSectionProps extends React.HTMLAttributes<HTMLDivElement> {
  children?: React.ReactNode;
}

// Sub-component: divided section inside Card
Card.Section = function CardSection({ children, className, ...props }: CardSectionProps) {
  return (
    <div
      className={cn(
        "py-[var(--reddb-spatial-inset-md)] border-t border-muted first:border-t-0",
        className
      )}
      {...props}
    >
      {children}
    </div>
  );
};

interface CardRowProps extends React.HTMLAttributes<HTMLDivElement> {
  children?: React.ReactNode;
}

// Only actionable rows should get hover and press feedback.
Card.Row = function CardRow({ children, className, ...props }: CardRowProps) {
  const interactive = Boolean(props.onClick);
  const row = listRow({ interactive }).root({ class: ["block last:border-b-0", className] });
  return (
    <div className={interactive ? quietControl({ ink: "inherit", class: row }) : row} {...props}>
      {children}
    </div>
  );
};

interface CardListItemProps extends React.HTMLAttributes<HTMLDivElement> {
  children?: React.ReactNode;
  actions?: React.ReactNode;
}

// Sub-component: List item with hover actions (macOS style)
Card.ListItem = function CardListItem({
  children,
  actions,
  className,
  ...props
}: CardListItemProps) {
  const interactive = Boolean(props.onClick);
  const slots = listRow({ interactive });
  const row = slots.root({ class: ["group last:border-b-0", className] });
  return (
    <div className={interactive ? quietControl({ ink: "inherit", class: row }) : row} {...props}>
      <div className={slots.text({ class: "flex-1" })}>{children}</div>
      {actions && <div className={slots.trailing()}>{actions}</div>}
    </div>
  );
};
