"use client";

import { button, buttonSpinner } from "@reddb-io/design-system/base/recipes";
import Icon from "@/shared/components/Icon";
import { navIcon } from "@/shared/icons/navIcons";
import { primitiveIcon } from "@/shared/icons/primitiveIcons";

// The dashboard's original variant names map to the Button appearance and tone axes.
const VARIANTS = {
  primary: { variant: "primary", tone: "neutral" },
  accent: { variant: "primary", tone: "neutral" },
  secondary: { variant: "secondary", tone: "neutral" },
  outline: { variant: "secondary", tone: "neutral" },
  ghost: { variant: "ghost", tone: "neutral" },
  warning: { variant: "primary", tone: "warning" },
  danger: { variant: "primary", tone: "danger" },
  success: { variant: "primary", tone: "success" },
} as const;

export type ButtonVariant = keyof typeof VARIANTS;

interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  children?: React.ReactNode;
  variant?: ButtonVariant;
  size?: "sm" | "md" | "lg";
  icon?: string;
  iconRight?: string;
  loading?: boolean;
  fullWidth?: boolean;
  className?: string;
}

export default function Button({
  children,
  variant = "primary",
  size = "md",
  icon,
  iconRight,
  disabled = false,
  loading = false,
  fullWidth = false,
  className,
  ...props
}: ButtonProps) {
  const appearance = VARIANTS[variant] ?? VARIANTS.primary;
  const spinner = buttonSpinner({ size });
  const renderIcon = (name: string) => (
    <Icon
      icon={primitiveIcon(name) ?? navIcon(name)}
      size={size}
      color="current"
      className="pointer-events-none"
    />
  );

  return (
    <button
      type="button"
      className={button({
        ...appearance,
        size,
        block: fullWidth,
        class: className,
      })}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      {...props}
    >
      {loading ? (
        <svg className={spinner.root()} viewBox="0 0 24 24" aria-hidden="true">
          <circle className={spinner.track()} cx="12" cy="12" r="9" strokeWidth="3" />
          <path
            className={spinner.head()}
            d="M21 12a9 9 0 0 0-9-9"
            strokeWidth="3"
            strokeLinecap="round"
          />
        </svg>
      ) : icon ? (
        renderIcon(icon)
      ) : null}
      {children}
      {iconRight && !loading && renderIcon(iconRight)}
    </button>
  );
}
