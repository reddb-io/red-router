"use client";
import { useEffect, useLayoutEffect, useState, type RefObject } from "react";
import { COMFORTABLE_CHART_RHYTHM, observeChartRhythm } from "../../src/chart";
import { whenNear, type ChartLoading } from "../../src/chart-loading";
export function useChartRhythm(probe: RefObject<HTMLElement | null>) {
  const [rhythm, setRhythm] = useState(COMFORTABLE_CHART_RHYTHM);
  useLayoutEffect(
    () =>
      probe.current ? observeChartRhythm(probe.current, setRhythm) : undefined,
    [probe],
  );
  return rhythm;
}
export function useElementBox(element: RefObject<HTMLElement | null>) {
  const [box, setBox] = useState<{
    width: number;
    height: number;
  }>();
  useLayoutEffect(() => {
    if (!element.current) return;
    const node = element.current,
      read = () => {
        const rect = node.getBoundingClientRect(),
          style = getComputedStyle(node),
          content = {
            width: Math.max(
              0,
              rect.width -
                (parseFloat(style.paddingLeft) || 0) -
                (parseFloat(style.paddingRight) || 0),
            ),
            height: Math.max(
              0,
              rect.height -
                (parseFloat(style.paddingTop) || 0) -
                (parseFloat(style.paddingBottom) || 0),
            ),
          };
        setBox((previous) =>
          previous?.width === content.width &&
          previous.height === content.height
            ? previous
            : content,
        );
      };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(node);
    return () => observer.disconnect();
  }, [element]);
  return box;
}
export function useChartLoading(
  figure: RefObject<HTMLElement | null>,
  loading: ChartLoading,
) {
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    if (loaded || !figure.current) return;
    if (loading === "eager") {
      setLoaded(true);
      return;
    }
    return whenNear(figure.current, () => setLoaded(true));
  }, [figure, loading, loaded]);
  return loaded;
}
/** A native component boundary over an optional, deferred drawing module. */
export function useChartEngine<T>(
  wanted: boolean,
  load: () => Promise<{
    default: T;
  }>,
) {
  const [engine, setEngine] = useState<T>();
  useEffect(() => {
    if (!wanted) return;
    let alive = true;
    void load().then((module) => {
      if (alive) setEngine(() => module.default);
    });
    return () => {
      alive = false;
    };
  }, [wanted, load]);
  return engine;
}
