"use client";
import { Skeleton } from "@reddb-io/design-system/base";

import { tokenColor } from "@reddb-io/design-system/base/recipes";

import {
  Fragment,
  useEffect,
  useState,
  useRef,
  type PointerEvent as ReactPointerEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";
import { useControllableValue } from "@reddb-io/design-system/base";
import {
  COMFORTABLE_CHART_RHYTHM,
  heatmapStep,
  observeChartRhythm,
  type ChartSeries,
} from "../../src/chart";
import { chartFigure } from "../../src/chart.variants";
import type { ChartLoading } from "../../src/chart-loading";
import {
  useChartEngine,
  useChartLoading,
  useChartRhythm,
  useElementBox,
} from "./chart-state";
let pending: ReturnType<typeof importPlot> | undefined;
const importPlot = () => import("./HeatmapPlot");
const loadPlot = () => (pending ??= importPlot());
import { type HeatmapPoint } from "../../src/core/heatmap";
export * from "../../src/core/heatmap";
import type { HeatmapContract } from "../../src/core/contracts/heatmap";
export interface HeatmapProps extends HeatmapContract {
  /** Extra classes, merged onto the chart's root `figure`. */
  className?: string;
}
export function Heatmap(props: HeatmapProps) {
  const {
    data,
    start,
    end,
    label = "Heatmap",
    series = 1, color,
    width,
    height,
    loading = "lazy",
    className = "",
  } = props;
  const figure = useRef<HTMLElement>(null),
    probe = useRef<HTMLSpanElement>(null),
    box = useElementBox(figure),
    rhythm = useChartRhythm(probe),
    wanted = useChartLoading(figure, loading),
    chart = { Engine: useChartEngine(wanted, loadPlot) };
  const FALLBACK_WIDTH = 640;
  const ROWS = 5;
  const drawingWidth =
    width ?? (box && box.width > 0 ? Math.floor(box.width) : FALLBACK_WIDTH);
  const drawingHeight = height ?? Math.round(rhythm.row * ROWS);
  // LayerChart's Calendar lays days out in the viewer's local calendar, so a
  // point belongs to the local day it falls on, whatever its time of day, and
  // points sharing a day add up. The ramp's top step is the busiest day shown.
  const dayOf = (date: Date): number =>
    new Date(date.getFullYear(), date.getMonth(), date.getDate()).valueOf();
  const valueByDay = (() => {
    const totals = new Map<number, number>();
    for (const point of data) {
      if (!Number.isFinite(point.value) || Number.isNaN(point.date.valueOf()))
        continue;
      const day = dayOf(point.date);
      totals.set(day, (totals.get(day) ?? 0) + point.value);
    }
    return totals;
  })();
  const maximum = (() => {
    const [first, last] = [dayOf(start), end.valueOf()];
    let largest = 0;
    for (const [day, value] of valueByDay) {
      if (day >= first && day < last) largest = Math.max(largest, value);
    }
    return largest;
  })();
  const stepOf = (date: Date): number =>
    heatmapStep(valueByDay.get(dayOf(date)), maximum);
  return (
    <>
      <figure
        ref={figure}
        data-ds-chart
        aria-busy={!chart.Engine || undefined}
      data-chart-loaded={chart.Engine ? "" : undefined}
        data-chart-kind={"heatmap"}
        data-chart-series={series}
        data-chart-width={width === undefined ? "fluid" : "fixed"}
        role={"img"}
        aria-label={label}
        style={{ "--color-primary": tokenColor(color, `var(--reddb-color-series-${series})`) } as import("react").CSSProperties}
      className={chartFigure({
          series,
          fluid: width === undefined,
          class: `w-full overflow-hidden rounded-lg ${className}`,
        })}
      >
        <span
          ref={probe}
          data-chart-rhythm-probe
          aria-hidden={"true"}
          className={
            "pointer-events-none invisible absolute start-0 top-0 h-[var(--reddb-spatial-control-height-md)] w-[var(--reddb-spatial-inset-sm)]"
          }
        />
        {chart.Engine ? (
          (() => {
            const Engine = chart.Engine!;
            return (
              <>
                <Engine
                  start={start}
                  end={end}
                  stepOf={stepOf}
                  width={drawingWidth}
                  height={drawingHeight}
                />
              </>
            );
          })()
        ) : (
          <>
            <div
              data-chart-placeholder
              aria-hidden={"true"}
              className={"w-full"}
              style={{
                height:
                  height === undefined
                    ? `calc(var(--reddb-spatial-control-height-md) * ${ROWS})`
                    : `${height}px`,
              }}
            ><Skeleton shape={"heatmap"} className="h-full max-w-none" /></div>
          </>
        )}
      </figure>
    </>
  );
}
export default Heatmap;
