"use client";

import Icon from "@/shared/components/Icon";
import { navIcon } from "@/shared/icons/navIcons";
import { primitiveIcon } from "@/shared/icons/primitiveIcons";
import { ArrowBigUp, CircleAlert } from "lucide-react";
import { useId, useState, useCallback } from "react";
import { useTranslations } from "next-intl";
import { field, input } from "@reddb-io/design-system/base/recipes";

interface InputProps extends Omit<React.InputHTMLAttributes<HTMLInputElement>, "size"> {
  label?: React.ReactNode;
  error?: React.ReactNode;
  hint?: React.ReactNode;
  icon?: string;
  inputClassName?: string;
}

export default function Input({
  label,
  type = "text",
  placeholder,
  value,
  onChange,
  error,
  hint,
  icon,
  disabled = false,
  required = false,
  className,
  inputClassName,
  id: externalId,
  onKeyDown: externalOnKeyDown,
  onKeyUp: externalOnKeyUp,
  ...props
}: InputProps) {
  const t = useTranslations("common");
  const slots = field();
  const generatedId = useId();
  const inputId = externalId || generatedId;
  const errorId = error ? `${inputId}-error` : undefined;
  const hintId = hint && !error ? `${inputId}-hint` : undefined;
  const capsLockId = `${inputId}-capslock`;
  const isPassword = type === "password";
  const [capsLockOn, setCapsLockOn] = useState(false);
  const [inputFocused, setInputFocused] = useState(false);

  const detectCapsLock = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (isPassword) {
        setCapsLockOn(e.getModifierState("CapsLock"));
      }
    },
    [isPassword]
  );

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      detectCapsLock(e);
      externalOnKeyDown?.(e);
    },
    [detectCapsLock, externalOnKeyDown]
  );

  const handleKeyUp = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      detectCapsLock(e);
      externalOnKeyUp?.(e);
    },
    [detectCapsLock, externalOnKeyUp]
  );

  const showCapsLock = isPassword && capsLockOn && inputFocused;
  const describedBy =
    [errorId, showCapsLock ? capsLockId : undefined, hintId].filter(Boolean).join(" ") || undefined;

  return (
    <div className={slots.root({ class: className })}>
      {label && (
        <label htmlFor={inputId} className={slots.label()}>
          {label}
          {required && (
            <span className={slots.required()} aria-hidden="true">
              *
            </span>
          )}
        </label>
      )}
      <div className="relative">
        {icon && (
          <div className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-[var(--reddb-spatial-inset-sm)] text-ink-muted">
            <Icon icon={primitiveIcon(icon) ?? navIcon(icon)} size="md" color="current" />
          </div>
        )}
        <input
          id={inputId}
          type={type}
          placeholder={placeholder}
          value={value}
          onChange={onChange}
          disabled={disabled}
          required={required}
          aria-required={required || undefined}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy}
          onKeyDown={handleKeyDown}
          onKeyUp={handleKeyUp}
          onFocus={(e) => {
            setInputFocused(true);
            props.onFocus?.(e);
          }}
          onBlur={(e) => {
            setInputFocused(false);
            setCapsLockOn(false);
            props.onBlur?.(e);
          }}
          className={input({
            class: [
              icon &&
                "ps-[calc(var(--reddb-spatial-inset-sm)+var(--reddb-spatial-icon-size-md)+var(--reddb-spatial-gap-md))]",
              inputClassName,
            ],
          })}
          {...props}
        />
      </div>
      {showCapsLock && (
        <p
          id={capsLockId}
          className={slots.help({
            class:
              "flex items-center gap-[var(--reddb-spatial-gap-sm)] text-feedback-warning-foreground",
          })}
          role="status"
          aria-live="polite"
        >
          <Icon icon={ArrowBigUp} size="sm" color="current" />
          {t("capsLockOn")}
        </p>
      )}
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
