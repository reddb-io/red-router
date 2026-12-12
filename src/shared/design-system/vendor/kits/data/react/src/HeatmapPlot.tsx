import { HEATMAP_FILLS } from "../../src/chart";
interface HeatmapPlotProps {
  start: Date;
  end: Date;
  stepOf: (date: Date) => number;
  width: number;
  height: number;
}
const ordinal = (date: Date) =>
  Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86400000;
function weekStart(date: Date) {
  const day = new Date(date.getFullYear(), date.getMonth(), date.getDate());
  day.setDate(day.getDate() - day.getDay());
  return ordinal(day);
}
export default function HeatmapPlot({
  start,
  end,
  stepOf,
  width,
  height,
}: HeatmapPlotProps) {
  const days: Date[] = [],
    date = new Date(start.getFullYear(), start.getMonth(), start.getDate());
  if (+date < +start) date.setDate(date.getDate() + 1);
  for (; +date < +end; date.setDate(date.getDate() + 1))
    days.push(new Date(date));
  const first = weekStart(start),
    columns = Math.max(1, (weekStart(end) - first) / 7 + 1),
    cell = Math.max(0, Math.min((width - 4) / columns, (height - 4) / 7));
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
      aria-hidden="true"
    >
      <g transform="translate(2 2)">
        {days.map((day) => (
          <rect
            key={+day}
            x={Math.floor((ordinal(day) - first) / 7) * cell}
            y={day.getDay() * cell}
            width={cell}
            height={cell}
            fill={HEATMAP_FILLS[stepOf(day)]}
            strokeWidth={1}
            className="lc-calendar-cell"
            data-heatmap-step={stepOf(day)}
          />
        ))}
      </g>
    </svg>
  );
}
