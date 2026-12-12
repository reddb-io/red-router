"use client";

import type { ComponentPropsWithRef, HTMLInputTypeAttribute } from "react";
import { input, type InputSize } from "../../src/input.variants";
import { resolveControlSize } from "../../src/core/control-size";
import { inputValue, type InputValue } from "../../src/core/input";
import { useControlSizeContext } from "./control-size-context";
import { useAccessibleControl } from "./use-accessible-control";

export interface InputProps<Type extends HTMLInputTypeAttribute = "text"> extends Omit<ComponentPropsWithRef<"input">, "type" | "value" | "size"> {
  /** Native input type, text by default. */
  type?: Type;
  /** Controlled native value; null clears a numeric input. */
  value?: ComponentPropsWithRef<"input">["value"] | null;
  /** The control height step, matching Button's `size` (default `md`). */
  size?: InputSize | null;
  /** The native `size` attribute: the visible width in characters. */
  htmlSize?: number;
  /** Native value: numbers/null for number and range, strings otherwise. onChange still receives its React event. */
  onValueChange?: (value: InputValue<Type>) => void;
}
/** Controlled value/onValueChange or native uncontrolled defaultValue. */
export function Input<Type extends HTMLInputTypeAttribute = "text">({ size, htmlSize, type, value, className, onChange, onValueChange, ref, ...rest }: InputProps<Type>) {
  const element = useAccessibleControl<HTMLInputElement>("Input", ref);
  const resolvedSize = resolveControlSize(size ?? undefined, useControlSizeContext());
  return <input {...rest} size={htmlSize} ref={element} type={type} value={value === null ? "" : value} className={input({ size: resolvedSize, class: className })}
    onChange={event => { const next = inputValue(event.currentTarget); onChange?.(event); onValueChange?.(next as InputValue<Type>); }} />;
}
