"use client";
import { afterFormReset } from "../../src/core/native-controls";
import { observePortalAppearance } from "../../src/core/portal-appearance";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
export function useValue<T>(value: T | undefined, fallback: T, changed?: (value: T) => void) {
  const [local, setLocal] = useState(fallback);
  const current = value === undefined ? local : value;
  const latest = useRef({ value, changed }); latest.current = { value, changed };
  const update = useCallback((next: T) => { if (latest.current.value === undefined) setLocal(next); latest.current.changed?.(next); }, []);
  const reset = useCallback((next: T) => { if (latest.current.value === undefined) setLocal(next); }, []);
  return [current, update, reset] as const;
}
/** Carry each independent appearance axis across a portal, including live subtree changes. */
export function usePortalAppearance(source: { current: HTMLElement | null }, open: boolean) {
  const [container, setContainer] = useState<HTMLElement>();
  const [attributes, setAttributes] = useState<Record<string, string>>({});
  useLayoutEffect(() => {
    if (!open || !source.current) return;
    return observePortalAppearance(source.current, next => { setAttributes(next.attributes); setContainer(next.container); });
  }, [source, open]);
  return { attributes, container };
}

/** Reconcile the composite's own state after the native reset default action. */
export function useNativeFormReset(source: { current: HTMLElement | null }, reset: () => void) {
  const latest = useRef(reset); latest.current = reset;
  useEffect(() => { const node = source.current; const form = node && "form" in node ? node.form as HTMLFormElement | null : node?.closest("form"); return afterFormReset(form, () => latest.current()); }, [source]);
}
