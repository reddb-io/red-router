"use client";

import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ComponentPropsWithRef } from "react";
import { flushSync } from "react-dom";
import { useAccessibleControl } from "./use-accessible-control";
import { useControlSizeContext } from "./control-size-context";
import { resolveControlSize } from "../../src/core/control-size";
import { select, type SelectSize } from "../../src/select.variants";
import { commitSelectValue, focusSelectTrigger, isFirstInvalidSelect, readSelectOptions, readSelectValue, selectLabel, writeSelectValue, type SelectOption } from "../../src/core/choices";
import type { SearchOptions } from "../../src/core/choice-search";
import type { FieldControlProps } from "../../src/core/field";
import { afterFormReset } from "../../src/core/native-controls";
import { SearchSelect } from "./SearchSelect";
export type { SelectOption } from "../../src/core/choices";

export interface SelectProps extends Omit<ComponentPropsWithRef<"select">, "value" | "size"> {
  /** Flat caller-owned options; native children can append options and optgroups. */
  options?: readonly SelectOption[];
  /** Performs an API search. Defaults to local fuzzy matching. */
  searchOptions?: SearchOptions;
  /** Controlled native value, including arrays for a multiple select. */
  value?: ComponentPropsWithRef<"select">["value"];
  /** Initial uncontrolled native value, including arrays for multiple selection. */
  defaultValue?: ComponentPropsWithRef<"select">["defaultValue"];
  /** Called with the first selected native value; onChange retains selectedOptions and its native React event. */
  onValueChange?: (value: string) => void;
  /** The control height step, matching Button's `size` (default `md`). */
  size?: SelectSize | null;
  /** The native `size` attribute: the number of visible rows. */
  htmlSize?: number;
}
const noOptions: readonly SelectOption[] = [];

export function Select({ options = noOptions, searchOptions, value, size, htmlSize, className, children, onChange, onValueChange, ref, ...rest }: SelectProps) {
  const element = useAccessibleControl<HTMLSelectElement>("Select", ref);
  const [choices, setChoices] = useState<readonly SelectOption[]>();
  const [added, setAdded] = useState<readonly SelectOption[]>([]);
  const [current, setCurrent] = useState<string | string[]>("");
  const [label, setLabel] = useState("");
  const [invalid, setInvalid] = useState(false);
  const fetched = useRef<readonly SelectOption[]>([]);
  const triggerId = `${useId()}-trigger`;
  const supplied = useRef(value); supplied.current = value;
  const enhanced = choices !== undefined;
  const search = useCallback<SearchOptions>(async (query, signal) => {
    const results = await (searchOptions?.(query, signal) ?? []);
    if (!signal.aborted) fetched.current = results;
    return results;
  }, [searchOptions]);
  // React falls back to the first enabled option on a rerender with a missing value.
  useLayoutEffect(() => {
    if (element.current && value !== undefined) writeSelectValue(element.current, value);
  });
  useEffect(() => {
    const native = element.current;
    if (!native) return;
    const refresh = () => {
      if (value !== undefined) writeSelectValue(native, value);
      setChoices(readSelectOptions(native, [...added, ...options]));
      setCurrent(readSelectValue(native));
    };
    refresh();
    const observer = new MutationObserver(refresh);
    observer.observe(native, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["disabled", "label", "value"] });
    return () => observer.disconnect();
  }, [value, options, added, children, rest.multiple, element]);
  useEffect(() => {
    if (element.current) setLabel(selectLabel(element.current));
  }, [rest.id, rest["aria-label"], rest["aria-labelledby"], element]);
  useEffect(() => {
    const native = element.current;
    if (enhanced && native && native === document.activeElement) focusSelectTrigger(native);
  }, [enhanced, element]);
  useEffect(() => afterFormReset(element.current?.form, () => {
    if (!element.current) return;
    if (supplied.current !== undefined) writeSelectValue(element.current, supplied.current);
    setCurrent(readSelectValue(element.current));
    setInvalid(false);
  }), [rest.form]);
  function choose(next: string | string[]) {
    if (!element.current) return;
    const ids = Array.isArray(next) ? next : [next];
    const missing = fetched.current.filter(option => ids.includes(option.value) && !choices?.some(choice => choice.value === option.value));
    if (missing.length) flushSync(() => setAdded([...added, ...missing]));
    commitSelectValue(element.current, next);
  }
  const fieldControl: FieldControlProps = {
    id: triggerId,
    "aria-describedby": rest["aria-describedby"],
    "aria-errormessage": rest["aria-errormessage"],
    "aria-invalid": rest["aria-invalid"] === true || rest["aria-invalid"] === "true" ? "true" : undefined,
  };
  const resolvedSize = resolveControlSize(size ?? undefined, useControlSizeContext());
  const picker = {
    label, options: choices ?? noOptions, searchOptions: searchOptions ? search : undefined, size: resolvedSize,
    disabled: rest.disabled, required: rest.required, clearable: false, triggerClass: className, form: false,
    error: invalid ? "Choose an option." : undefined, fieldControl,
  } as const;
  return <><select {...rest} size={htmlSize} ref={element} value={value} className={enhanced ? "sr-only" : select({ size: resolvedSize, class: className })}
    tabIndex={enhanced ? -1 : rest.tabIndex} aria-hidden={enhanced ? true : rest["aria-hidden"]}
    onFocus={event => { rest.onFocus?.(event); if (enhanced) focusSelectTrigger(event.currentTarget); }}
    onInvalid={event => {
      rest.onInvalid?.(event);
      if (enhanced && !event.defaultPrevented) {
        event.preventDefault();
        setInvalid(true);
        if (isFirstInvalidSelect(event.currentTarget)) focusSelectTrigger(event.currentTarget);
      }
    }}
    onChange={event => {
      const next = event.currentTarget.value;
      if (value === undefined) setCurrent(readSelectValue(event.currentTarget));
      setInvalid(false);
      onChange?.(event);
      onValueChange?.(next);
    }}>
    {options.map(option => <option key={option.value} value={option.value} disabled={option.disabled}>{option.label}</option>)}{children}
    {added.filter(option => !options.some(choice => choice.value === option.value)).map(option => <option key={option.value} value={option.value} disabled={option.disabled}>{option.label}</option>)}
  </select>
    {choices && (rest.multiple
      ? <SearchSelect {...picker} multiple value={Array.isArray(current) ? current : []} onValueChange={choose} />
      : <SearchSelect {...picker} value={typeof current === "string" ? current : ""} placeholder={choices.find(option => option.value === "")?.label} onValueChange={choose} />)}
  </>;
}
