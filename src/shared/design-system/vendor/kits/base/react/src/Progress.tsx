import { segmentGeometry } from "../../src/core/segments";
import { segments as segmentStyles } from "../../src/segments.variants";
import type { ComponentPropsWithRef } from "react";
import { progress } from "../../src/progress.variants";
import {
  formatPercent,
  normalizeRange,
  isDeterminate,
} from "../../src/progress.behavior";
import type { Tone } from "../../src/tone";

export interface ProgressProps extends Omit<
  ComponentPropsWithRef<"div">,
  "children"
> {
  /** Omit or use null for indeterminate work. */
  value?: number | null;
  /** Lower bound of the scale. */
  min?: number;
  /** Upper bound; invalid or collapsed ranges are normalized safely. */
  max?: number;
  /** Accessible name of the reading. */
  label?: string;
  /** Formats the clamped value for visible and audible reading. */
  formatValue?: (value: number) => string;
  /** Shared semantic meaning; neutral uses ink. */
  tone?: Tone;
  /** Show the accessible name and normalized reading above the track. */
  summary?: boolean;
  /** Decorative divisions, bounded to 128; exact readings are preserved. */
  segments?: number;
  /** Maximum segments per row; omitted, keeps one row. */
  segmentColumns?: number;
}
export function Progress({
  value,
  min = 0,
  max = 100,
  label = "Progress",
  summary = false,
  formatValue,
  tone = "neutral",
  segments,
  segmentColumns,
  className,
  ...rest
}: ProgressProps) {
  const determinate = isDeterminate(value);
  const range = normalizeRange(isDeterminate(value) ? value : min, min, max);
  const valueText = determinate
    ? (formatValue?.(range.value) ?? formatPercent(range))
    : "In progress";
  const slots = progress({ tone, indeterminate: !determinate });
  const discrete =
    segments === undefined
      ? undefined
      : segmentGeometry(segments, range.percent, segmentColumns);
  const discreteSlots = segmentStyles();
  return (
    <div
      {...rest}
      data-progress
      data-state={determinate ? "determinate" : "indeterminate"}
      className={slots.root({ class: className })}
      role="progressbar"
      aria-label={label}
      aria-valuemin={range.min}
      aria-valuemax={range.max}
      aria-valuenow={determinate ? range.value : undefined}
      aria-valuetext={valueText}
    >
      {summary && (
        <div
          data-progress-summary
          className={slots.summary()}
          aria-hidden="true"
        >
          <span className={slots.label()}>{label}</span>
          <span className={slots.value()}>{valueText}</span>
        </div>
      )}
      {discrete && determinate ? (
        <div
          data-progress-track
          data-segmented
          data-aggregated={discrete.aggregated || undefined}
          className={discreteSlots.track()}
          style={{
            gridTemplateColumns: `repeat(${discrete.columns}, minmax(0, 1fr))`,
          }}
          aria-hidden="true"
        >
          {discrete.fills.map((fill, i) => (
            <div key={i} className={discreteSlots.cell()}>
              <div
                data-segment-fill
                className={slots.indicator({ class: discreteSlots.fill() })}
                style={{ width: `${fill}%` }}
              />
            </div>
          ))}
        </div>
      ) : (
        <div data-progress-track className={slots.track()} aria-hidden="true">
          <div
            data-progress-indicator
            className={slots.indicator()}
            style={{ width: determinate ? `${range.percent}%` : undefined }}
          />
        </div>
      )}
    </div>
  );
}
