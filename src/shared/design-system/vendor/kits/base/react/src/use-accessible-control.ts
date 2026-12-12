"use client";
import { useEffect, useImperativeHandle, useRef, type Ref } from "react";
import { checkButtonName, checkFieldName } from "../../src/core/a11y";

/** Native refs and lifecycle only; both renderers run the same DOM diagnostics. */
export function useAccessibleControl<T extends HTMLElement>(component: string, ref?: Ref<T>, fromContent = false) {
  const element = useRef<T>(null);
  useImperativeHandle(ref, () => element.current!, []);
  useEffect(() => {
    if (fromContent) checkButtonName(component, element.current ?? undefined);
    else checkFieldName(component, element.current ?? undefined);
  });
  return element;
}
