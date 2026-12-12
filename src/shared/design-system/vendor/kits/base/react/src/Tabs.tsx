"use client";
import { useEffect, useId, useLayoutEffect, useRef, type ReactNode } from "react";
import { Tabs as Managed } from "@base-ui/react/tabs";
import { Button } from "./Button";
import { tabs } from "../../src/tabs.variants";
import type { TabsContract } from "../../src/core/contracts/tabs";
import { useValue } from "./state";
export interface TabsProps extends TabsContract {
  /** Called with a newly selected tab value. */
  onValueChange?: (value: string) => void;
  /** Caller-owned content rendered in each panel, receiving its stable value. */
  children?: (item: { value: string }) => ReactNode;
  /** Optional content placed before the tablist, outside its keyboard navigation. */
  leading?: ReactNode;
  /** Optional actions placed beside the tablist. */
  actions?: ReactNode;
  /** Additional root classes. */
  className?: string;
}
export function Tabs(props: TabsProps) {
  const { label, items, value = "", orientation = "horizontal", disabled = false, followHash = false, size = "sm", onValueChange, children, actions, leading, className, overflow = "wrap", innerClass, headerClass, listClass, triggerClass, contentClass } = props;
  const [current, setCurrent] = useValue(props.value, value, onValueChange), id = useId(), element = useRef<HTMLDivElement>(null), styles = tabs({ size, overflow });
  // Base UI intentionally keeps disabled tabs focusable. The canonical DS
  // contract uses native disabled buttons, also when the whole set is disabled.
  useLayoutEffect(() => {
    for (const tab of element.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? []) {
      tab.disabled = disabled || !!items.find(item => item.value === tab.dataset.tabKey)?.disabled;
    }
  }, [disabled, items]);
  const selected = items.some(item => !item.disabled && item.value === current) ? current : items.find(item => !item.disabled)?.value ?? "";
  const latest = useRef({ items, selected }); latest.current = { items, selected };
  useEffect(() => {
    if (!followHash) return;
    let pending: ReturnType<typeof setTimeout> | undefined;
    const selectFragment = () => {
      let fragment: string; try { fragment = decodeURIComponent(location.hash.slice(1)); } catch { return; }
      const target = document.getElementById(fragment);
      if (!target || !element.current?.contains(target)) return;
      const panel = [...element.current.querySelectorAll<HTMLElement>("[data-tabs-owner]")].find(panel => panel.dataset.tabsOwner === id && panel.contains(target));
      const next = panel?.dataset.tabValue;
      if (!next || !latest.current.items.some(item => !item.disabled && item.value === next)) return;
      if (next !== latest.current.selected) setCurrent(next);
      clearTimeout(pending); pending = setTimeout(() => { const target = document.getElementById(fragment); target?.focus({ preventScroll: true }); target?.scrollIntoView?.({ block: "nearest" }); }, 0);
    };
    selectFragment(); window.addEventListener("hashchange", selectFragment);
    return () => { clearTimeout(pending); window.removeEventListener("hashchange", selectFragment); };
  }, [followHash, id, setCurrent]);
  const list = <Managed.List aria-label={label} data-overflow={overflow} activateOnFocus className={styles.list({ class: `${actions || leading ? "min-w-0 flex-1 border-b-0" : ""} ${listClass ?? ""}` })}>
    {items.map(item => <Managed.Tab key={item.value} value={item.value} data-tab-key={item.value} disabled={disabled || item.disabled} data-state={selected === item.value ? "active" : "inactive"} className={styles.trigger({ class: triggerClass })} render={native => <Button {...native} variant="ghost" size={size} disabled={disabled || item.disabled} />}>{item.label}</Managed.Tab>)}
  </Managed.List>;
  return <div ref={element} data-tabs aria-label={label} className={styles.root({ class: className })}>
    <Managed.Root value={selected} onValueChange={next => { if (typeof next === "string" && next !== selected && !disabled) setCurrent(next); }} orientation={orientation} aria-label={label} className={styles.inner({ class: innerClass })}>
      {actions || leading ? <div data-tabs-header className={styles.bar({ class: headerClass })}>{leading}{list}{actions}</div> : list}
      {items.map(item => <Managed.Panel key={item.value} value={item.value} keepMounted hidden={selected !== item.value} tabIndex={0} data-tabs-owner={id} data-tab-value={item.value} className={styles.content({ class: contentClass })}>{children?.({ value: item.value })}</Managed.Panel>)}
    </Managed.Root>
  </div>;
}
