"use client";

import { badge, statusIndicator } from "@reddb-io/design-system/base/recipes";
import Icon from "@/shared/components/Icon";
import { navIcon } from "@/shared/icons/navIcons";
import { primitiveIcon } from "@/shared/icons/primitiveIcons";

// Preserve legacy variant names while separating meaning and emphasis.
const VARIANTS = {
  default: { tone: "neutral", variant: "tinted" },
  primary: { tone: "neutral", variant: "filled" },
  outline: { tone: "neutral", variant: "outline" },
  success: { tone: "success", variant: "tinted" },
  warning: { tone: "warning", variant: "tinted" },
  error: { tone: "danger", variant: "tinted" },
  danger: { tone: "danger", variant: "tinted" },
  info: { tone: "info", variant: "tinted" },
} as const;

export type BadgeVariant = keyof typeof VARIANTS;

interface BadgeProps {
  children?: React.ReactNode;
  variant?: BadgeVariant;
  size?: "sm" | "md" | "lg";
  dot?: boolean;
  icon?: string;
  className?: string;
}

export default function Badge({
  children,
  variant = "default",
  size = "md",
  dot = false,
  icon,
  className,
}: BadgeProps) {
  const appearance = VARIANTS[variant] ?? VARIANTS.default;
  return (
    <span
      className={badge({
        ...appearance,
        class: [size === "lg" && "text-label px-[var(--reddb-spatial-inset-sm)]", className],
      })}
    >
      {dot && (
        <span className={statusIndicator({ tone: appearance.tone }).mark()} aria-hidden="true" />
      )}
      {icon && <Icon icon={primitiveIcon(icon) ?? navIcon(icon)} size="sm" color="current" />}
      {children}
    </span>
  );
}
