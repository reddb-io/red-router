"use client";

import type { ComponentPropsWithRef } from "react";
import { textarea } from "../../src/textarea.variants";
import { useAccessibleControl } from "./use-accessible-control";

export interface TextareaProps extends ComponentPropsWithRef<"textarea"> {
  /** New native string value; onChange still receives its React event. */
  onValueChange?: (value: string) => void;
}
export function Textarea({ className, onChange, onValueChange, ref, ...rest }: TextareaProps) {
  const element = useAccessibleControl<HTMLTextAreaElement>("Textarea", ref);
  return <textarea {...rest} ref={element} className={textarea({ class: className })}
    onChange={event => { onChange?.(event); onValueChange?.(event.currentTarget.value); }} />;
}
