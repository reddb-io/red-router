"use client";

import { ChevronDown, CircleAlert } from "lucide-react";
import Icon from "@/shared/components/Icon";
import { useId } from "react";
import { useTranslations } from "next-intl";
import { field, select } from "@reddb-io/design-system/base/recipes";

interface SelectOption {
  value: string;
  label: string;
}

interface SelectProps extends Omit<React.SelectHTMLAttributes<HTMLSelectElement>, "size"> {
  label?: React.ReactNode;
  options?: SelectOption[];
  placeholder?: string;
  error?: React.ReactNode;
  hint?: React.ReactNode;
  selectClassName?: string;
  /** Keep the placeholder selectable after a real value is chosen. */
  placeholderDisabled?: boolean;
}

export default function Select({
  label,
  options = [],
  value,
  onChange,
  placeholder,
  error,
  hint,
  disabled = false,
  required = false,
  className,
  selectClassName,
  placeholderDisabled = true,
  id: externalId,
  children,
  ...props
}: SelectProps) {
  const t = useTranslations("common");
  const slots = field();
  const generatedId = useId();
  const selectId = externalId || generatedId;
  const errorId = error ? `${selectId}-error` : undefined;
  const hintId = hint && !error ? `${selectId}-hint` : undefined;
  const describedBy = [errorId, hintId].filter(Boolean).join(" ") || undefined;

  return (
    <div className={slots.root({ class: className })}>
      {label && (
        <label htmlFor={selectId} className={slots.label()}>
          {label}
          {required && (
            <span className={slots.required()} aria-hidden="true">
              *
            </span>
          )}
        </label>
      )}
      <div className="relative">
        <select
          id={selectId}
          value={value}
          onChange={onChange}
          disabled={disabled}
          required={required}
          aria-required={required || undefined}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy}
          className={select({
            class: [
              !props.multiple &&
                "appearance-none pe-[calc(var(--reddb-spatial-inset-sm)+var(--reddb-spatial-icon-size-md)+var(--reddb-spatial-gap-md))]",
              selectClassName,
            ],
          })}
          {...props}
        >
          {!children && (placeholder ?? t("selectOption")) && (
            <option
              value=""
              disabled={placeholderDisabled}
              className="bg-background text-ink-muted"
            >
              {placeholder ?? t("selectOption")}
            </option>
          )}
          {!children &&
            options.map((option) => (
              <option
                key={option.value}
                value={option.value}
                className="bg-background text-foreground"
              >
                {option.label}
              </option>
            ))}
          {children}
        </select>
        {!props.multiple && (
          <div
            className="pointer-events-none absolute inset-y-0 end-0 flex items-center pe-[var(--reddb-spatial-inset-sm)] text-ink-muted"
            aria-hidden="true"
          >
            <Icon icon={ChevronDown} size="md" color="current" />
          </div>
        )}
      </div>
      {error && (
        <p
          id={errorId}
          className={slots.error({ class: "flex items-center gap-[var(--reddb-spatial-gap-sm)]" })}
          role="alert"
        >
          <Icon icon={CircleAlert} size="sm" color="current" />
          {error}
        </p>
      )}
      {hint && !error && (
        <p id={hintId} className={slots.help()}>
          {hint}
        </p>
      )}
    </div>
  );
}
