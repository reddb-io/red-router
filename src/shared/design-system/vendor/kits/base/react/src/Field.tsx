"use client";

import { useEffect, useId, type ReactNode } from "react";
import { warnA11y } from "../../src/core/a11y";
import { field } from "../../src/field.variants";
import { Label } from "./Label";
import { fieldAssociation, type FieldContractProps, type FieldControlProps } from "../../src/core/field";

export interface FieldProps extends FieldContractProps {
  /** Additional classes on the field root. */
  className?: string;
  /** Render the control with the complete accessible association. */
  children: (control: FieldControlProps) => ReactNode;
}
export function Field({ label, help, error, required = false, id, layout = "stacked", className, children }: FieldProps) {
  useEffect(() => { if (!label?.trim()) warnA11y("Field", "has an empty `label`, so its control has no accessible name", "Give the Field a visible `label`."); }, [label]);
  const generated = useId();
  const controlId = id ?? `${generated}-control`;
  const { control, helpId, errorId } = fieldAssociation({ id: controlId, help, error, required });
  const slots = field({ layout });
  const content = children(control);
  return <div className={slots.root({ class: className })} data-field-layout={layout} data-field-invalid={error ? "true" : undefined}>
    {layout === "inline" && content}
    <Label className={slots.label()} htmlFor={controlId}>{label}{required && <><span className={slots.required()} aria-hidden="true">*</span><span className="sr-only"> (required)</span></>}</Label>
    {layout !== "inline" && content}
    {help && <p id={helpId} className={slots.help()}>{help}</p>}
    {error && <p id={errorId} className={slots.error()} role="alert">{error}</p>}
  </div>;
}
