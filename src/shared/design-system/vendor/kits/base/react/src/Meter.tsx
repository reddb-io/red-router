import { segmentGeometry } from "../../src/core/segments";
import { segments as segmentStyles } from "../../src/segments.variants";
import type { ComponentPropsWithRef } from "react";
import { meter, type MeterTone } from "../../src/meter.variants";
import { formatPercent, normalizeRange } from "../../src/progress.behavior";

export interface MeterProps extends Omit<
  ComponentPropsWithRef<"div">,
  "children"
> {
  /** Measured value, clamped into the normalized range. */
  value: number;
  /** Lower bound of the scale. */
  min?: number;
  /** Upper bound; invalid or collapsed ranges are normalized safely. */
  max?: number;
  /** Accessible name of the reading. */
  label?: string;
  /** Formats the clamped value for visible and audible reading. */
  formatValue?: (value: number) => string;
  /** Shared semantic meaning; neutral uses ink. */
  tone?: MeterTone;
  /** Track beside the reading or below its summary. */
  layout?: "stacked" | "inline";
  /** Hide the visible label while retaining the accessible name. */
  labelHidden?: boolean;
  /** Decorative divisions, bounded to 128; exact readings are preserved. */
  segments?: number;
  /** Maximum segments per row; omitted, keeps one row. */
  segmentColumns?: number;
}
export function Meter({
  value,
  min = 0,
  max = 100,
  label = "Meter",
  layout = "stacked",
  labelHidden = false,
  formatValue,
  tone = "neutral",
  segments,
  segmentColumns,
  className,
  ...rest
}: MeterProps) {
  const range = normalizeRange(value, min, max);
  const valueText = formatValue?.(range.value) ?? formatPercent(range);
  const slots = meter({ tone, layout, labelHidden });
  const discrete =
    segments === undefined
      ? undefined
      : segmentGeometry(segments, range.percent, segmentColumns);
  const discreteSlots = segmentStyles();
  return (
    <div
      {...rest}
      data-meter
      data-tone={tone}
      className={slots.root({ class: className })}
      role="meter"
      aria-label={label}
      aria-valuemin={range.min}
      aria-valuemax={range.max}
      aria-valuenow={range.value}
      aria-valuetext={valueText}
    >
      <div data-meter-summary className={slots.summary()} aria-hidden="true">
        <span className={slots.label()}>{label}</span>
        <span className={slots.value()}>{valueText}</span>
      </div>
      {discrete ? (
        <div
          data-meter-track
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
        <div data-meter-track className={slots.track()} aria-hidden="true">
          <div
            data-meter-indicator
            className={slots.indicator()}
            style={{ width: `${range.percent}%` }}
          />
        </div>
      )}
    </div>
  );
}
