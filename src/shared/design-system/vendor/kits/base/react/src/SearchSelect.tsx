"use client";
import { useEffect, useId, useRef, useState, type CSSProperties } from "react";
import { Combobox as Managed } from "@base-ui/react/combobox";
import { Field } from "./Field";
import { Button } from "./Button";
import { Icon } from "./Icon";
import { input } from "../../src/input.variants";
import { popover } from "../../src/popover.variants";
import { afterFormReset } from "../../src/core/native-controls";
import { mergeChoices, requestChoices, type SearchResult } from "../../src/core/choice-search";
import { isFirstInvalidSelect } from "../../src/core/choices";
import { searchSelect, searchSelectOptions, type SearchSelectOption } from "../../src/search-select.variants";
import type { SearchSelectContract } from "../../src/core/contracts/searchselect";
import type { FieldControlProps } from "../../src/core/field";
import { usePortalAppearance, useValue } from "./state";
import { useControlSizeContext } from "./control-size-context";
import { resolveControlSize } from "../../src/core/control-size";
import { floatingLayer } from "../../src/popover.variants";
interface Common extends SearchSelectContract {
  /** Additional Field root classes. */
  className?: string;
  /** Reports changes to the searchable popup's open state. */
  onOpenChange?: (open: boolean) => void;
}
interface Single extends Common {
  /** Enable multiple selection with removable chips; defaults to false. */
  multiple?: false;
  /** Selected option value. */
  value?: string;
  /** Reports selection, removal and clearing. */
  onValueChange?: (value: string) => void;
}
interface Multiple extends Common {
  /** Enable multiple selection with removable chips. */
  multiple: true;
  /** Selected option values. */
  value?: string[];
  /** Reports selection, removal and clearing. */
  onValueChange?: (value: string[]) => void;
}
export type SearchSelectProps = Single | Multiple;
export function SearchSelect(props: SearchSelectProps) {
  const { label, options, searchOptions, multiple = false, value = multiple ? [] : "", name, form, fieldControl, help, error, required = false, disabled = false, placeholder = "Choose an option", searchPlaceholder = "Search options", emptyText = "No matching options", requiredMessage = "Choose at least one option.", clearable = true, open = false, size: ownSize, className, triggerClass, contentClass, onOpenChange } = props;
  const fieldSize = resolveControlSize(ownSize, useControlSizeContext());
  const errorId = `${useId()}-error`;
  const [current, setCurrent, resetCurrent] = useValue<string | string[]>(props.value, value, next => {
    if (props.multiple) props.onValueChange?.(Array.isArray(next) ? next : []); else props.onValueChange?.(typeof next === "string" ? next : "");
  });
  const [active, setActive] = useValue(props.open, open, onOpenChange), [query, setQuery] = useState(""), [invalid, setInvalid] = useState(false);
  const [remote, setRemote] = useState<SearchResult>(), [remembered, setRemembered] = useState<readonly SearchSelectOption[]>([]);
  const anchor = useRef<HTMLButtonElement>(null), search = useRef<HTMLInputElement>(null), native = useRef<HTMLSelectElement>(null), initial = useRef(value), latest = useRef(props); latest.current = props;
  const portal = usePortalAppearance(anchor, active), styles = searchSelect(), selected = Array.isArray(current) ? current : current ? [current] : [];
  const result = remote?.query === query ? remote : undefined;
  const available = searchOptions ? mergeChoices(remembered, options, result?.options ?? []) : options;
  const labels = selected.map(value => available.find(option => option.value === value)?.label ?? value), summary = labels.length > 1 ? `${labels.length} selected` : labels[0] ?? placeholder;
  const filtered = searchOptions ? result?.options ?? (query ? [] : options) : searchSelectOptions(options, query);
  const searchStatus = searchOptions && !result ? "Searching…" : result?.failed ? "Could not load options" : emptyText;
  const fieldError = error ?? (invalid && !selected.length ? requiredMessage : undefined);
  const change = (next: string | string[]) => {
    if (searchOptions) {
      const ids = Array.isArray(next) ? next : [next];
      setRemembered(available.filter(option => ids.includes(option.value)));
    }
    setInvalid(false);
    setCurrent(next);
  };
  const changeOpen = (next: boolean) => { setQuery(""); setActive(next); };
  useEffect(() => { if (!active) setQuery(""); }, [active]);
  useEffect(() => {
    setRemote(undefined);
    if (active && !disabled && searchOptions) return requestChoices(searchOptions, query, setRemote);
  }, [active, disabled, query, searchOptions]);
  useEffect(() => { if (disabled && active) changeOpen(false); }, [disabled, active]);
  useEffect(() => afterFormReset(native.current?.form, () => { setInvalid(false); resetCurrent(latest.current.value ?? initial.current); }), [form, resetCurrent]);
  const remove = (value?: string) => { anchor.current?.focus(); change(multiple ? selected.filter(item => value !== undefined && item !== value) : ""); };
  const picker = (control: FieldControlProps) => <div className="grid gap-[var(--reddb-spatial-gap-sm)]" data-search-select data-multiple={multiple}>
    {form !== false && <select ref={native} name={name} form={form} multiple={multiple} value={multiple ? selected : selected[0] ?? ""} disabled={disabled} required={required} tabIndex={-1} aria-hidden="true" className="sr-only"
      onChange={event => change(multiple ? [...event.currentTarget.selectedOptions].map(option => option.value) : event.currentTarget.value)}
      onInvalid={event => {
        event.preventDefault();
        setInvalid(true);
        if (isFirstInvalidSelect(event.currentTarget)) anchor.current?.focus();
      }}>
      {!multiple && !available.some(option => option.value === "") && <option value="">{placeholder}</option>}{available.map(option => <option key={option.value} value={option.value} disabled={option.disabled}>{option.label}</option>)}
    </select>}
    <Managed.Root<string, boolean> multiple={multiple} value={multiple ? selected : selected[0] ?? null} onValueChange={next => { change(next ?? ""); setQuery(""); if (!multiple) changeOpen(false); }} inputValue={query} onInputValueChange={setQuery} open={active} onOpenChange={changeOpen} disabled={disabled} items={filtered.map(option => option.value)} filter={null} itemToStringLabel={value => available.find(option => option.value === value)?.label ?? value}>
      <div className={styles.row()}>
        <Managed.Trigger ref={anchor} render={nativeProps => <Button {...control} {...nativeProps} role="button" aria-haspopup="dialog" disabled={disabled} size={fieldSize} className={input({ size: fieldSize, class: styles.trigger({ class: triggerClass }) })} />} aria-label={`${summary}, ${label}${required ? ", required" : ""}`} data-search-select-trigger>
          <span className={styles.summary({ class: !selected.length ? styles.placeholder() : undefined })}>{summary}</span><Icon icon="chevron-down" size="text" className={styles.chevron({ withClear: clearable && selected.length > 0 })} aria-hidden="true" />
        </Managed.Trigger>
        {clearable && selected.length > 0 && <Button variant="ghost" size={fieldSize} disabled={disabled} className={styles.clear()} aria-label={`Clear ${label}`} title={`Clear ${label}`} onClick={() => remove()} data-search-select-clear><Icon icon="x" size="text" aria-hidden="true" /></Button>}
      </div>
      <Managed.Portal container={portal.container}><Managed.Positioner className={floatingLayer()} style={{ "--bits-popover-anchor-width": "var(--anchor-width)", "--bits-popover-content-available-height": "var(--available-height)" } as CSSProperties} {...portal.attributes} sideOffset={8} collisionPadding={8} align="start">
        <Managed.Popup role="dialog" aria-label={label} initialFocus={search} data-search-select-surface className={popover({ class: styles.content({ class: contentClass }) })}>
          <Managed.Input ref={search} aria-label={`Search ${label}`} placeholder={searchPlaceholder} className={input({ size: fieldSize, class: styles.search() })} />
          <Managed.List className={styles.list()}>{filtered.map(option => <Managed.Item key={option.value} value={option.value} disabled={option.disabled} className={styles.item()}>
            <span className={styles.option()}>{option.label}{option.description && <span className={styles.description()}>{option.description}</span>}</span>{selected.includes(option.value) && <><span aria-hidden="true">✓</span><span className="sr-only">Selected</span></>}
          </Managed.Item>)}</Managed.List>
          {!filtered.length && <span role="status" className={styles.empty()}>{searchStatus}</span>}
        </Managed.Popup>
      </Managed.Positioner></Managed.Portal>
    </Managed.Root>
    {multiple && selected.length > 0 && <ul className={styles.chips()} aria-label={`Selected ${label}`}>{selected.map((value, index) => <li key={value} className="min-w-0 max-w-full"><Button variant="secondary" size="sm" className={styles.chip()} disabled={disabled} aria-label={`${labels[index]}, remove from ${label}`} onClick={() => remove(value)} data-search-select-chip><span className="min-w-0 truncate">{labels[index]}</span><Icon icon="x" size="text" aria-hidden="true" /></Button></li>)}</ul>}
    <span className="sr-only" role="status">{labels.length ? labels.join(", ") : "No options selected"}</span>
  </div>;
  if (fieldControl) {
    return <div className={styles.root({ class: className })}>
      {picker({ ...fieldControl, "aria-invalid": fieldError ? "true" : fieldControl["aria-invalid"], "aria-errormessage": fieldError ? errorId : fieldControl["aria-errormessage"] })}
      {fieldError && <span id={errorId} className="sr-only" role="alert">{fieldError}</span>}
    </div>;
  }
  return <Field label={label} help={help} error={fieldError} required={required} className={styles.root({ class: className })}>{picker}</Field>;
}
