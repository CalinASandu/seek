import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { formatSize } from "../../lib/format";
import { DAY, type Flow, type Point } from "../../lib/history";

export interface Line {
  id: string;
  name: string;
  /** CSS colour (a `--chart-N` token). */
  color: string;
  points: Point[];
}

interface Props {
  lines: Line[];
  focus: string;
  onFocus: (id: string) => void;
  flows: Flow[];
  bucketMs: number;
  from: number;
  now: number;
  /** Changes when the range changes: the lines draw in again. */
  drawKey: string;
}

const H_LINE = 220;
const H_GAP = 30;
const H_BARS = 64;
const M = { top: 14, right: 64, bottom: 24, left: 44 };

export function useWidth<T extends HTMLElement>(): [React.RefObject<T | null>, number] {
  const ref = useRef<T>(null);
  const [w, setW] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    setW(el.clientWidth);
    const ro = new ResizeObserver(() => setW(el.clientWidth));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, w];
}

/** Time ticks that suit the span: weeks, months, quarters or years, at most 6. */
export function timeTicks(from: number, to: number): { t: number; label: string }[] {
  const span = to - from;
  const out: { t: number; label: string }[] = [];
  if (!Number.isFinite(span)) return out; // the month loop below would never end
  if (span <= 45 * DAY) {
    const d = new Date(to);
    // by the calendar: 7 x 24 h back from midnight lands an hour off, on the wrong day, across a clock change
    for (let n = 0; ; n++) {
      const t = new Date(d.getFullYear(), d.getMonth(), d.getDate() - 7 * n).getTime();
      if (!(t >= from)) break;
      out.unshift({ t, label: new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short" }) });
    }
    return out;
  }
  const step = span <= 200 * DAY ? 1 : span <= 400 * DAY ? 2 : span <= 3 * 365 * DAY ? 6 : 12;
  const f = new Date(from);
  let y = f.getFullYear();
  let m = f.getMonth() + 1;
  while (true) {
    if (m > 11) {
      y += Math.floor(m / 12);
      m %= 12;
    }
    const t = new Date(y, m, 1).getTime();
    if (t > to) break;
    if (m % step === 0) {
      const label =
        step === 12 || m === 0
          ? String(y)
          : new Date(t).toLocaleDateString(undefined, { month: "short" });
      out.push({ t, label });
    }
    m += 1;
  }
  return out.slice(-6);
}

/** The drive at time `t`, read the way the line is drawn: straight between the two points around it. Null before the first. */
function pointAt(points: Point[], t: number): Point | null {
  const i = points.findIndex((p) => p.t > t);
  if (i === 0) return null;
  if (i < 0) return points[points.length - 1] ?? null;
  const a = points[i - 1]!;
  const b = points[i]!;
  const k = (t - a.t) / Math.max(1, b.t - a.t);
  return { ...a, t, used: a.used + (b.used - a.used) * k, total: a.total + (b.total - a.total) * k };
}

/** The bar a time falls in: nothing over a gap between bars. An hour of slack for a week with a clock change. */
export function flowAt(flows: Flow[], t: number, bucketMs: number): Flow | null {
  const f = [...flows].reverse().find((x) => x.start <= t);
  return f && t < f.start + bucketMs + 3_600_000 ? f : null;
}

/** A rounded-top bar from the baseline: 4 px radius on the end away from it. */
export function bar(x: number, w: number, y0: number, y1: number): string {
  const up = y1 < y0;
  const h = Math.abs(y1 - y0);
  const r = Math.min(3, w / 2, h);
  if (h < 0.5) return "";
  return up
    ? `M${x},${y0}V${y1 + r}Q${x},${y1} ${x + r},${y1}H${x + w - r}Q${x + w},${y1} ${x + w},${y1 + r}V${y0}Z`
    : `M${x},${y0}V${y1 - r}Q${x},${y1} ${x + r},${y1}H${x + w - r}Q${x + w},${y1} ${x + w},${y1 - r}V${y0}Z`;
}

export function TimeChart({ lines, focus, onFocus, flows, bucketMs, from, now, drawKey }: Props) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const [hover, setHover] = useState<number | null>(null);
  const w = Math.max(0, width - M.left - M.right);
  const lineTop = M.top;
  const lineBottom = M.top + H_LINE;
  const barsTop = lineBottom + M.bottom + H_GAP;
  const barsMid = barsTop + H_BARS / 2;
  const height = barsTop + H_BARS + 6;

  const x = (t: number) => M.left + ((t - from) / Math.max(1, now - from)) * w;

  // % full, from a floor that keeps the movement visible up to 100 (the "full" line is always in view)
  const lo = useMemo(() => {
    let min = 100;
    for (const l of lines)
      for (const p of l.points) if (p.t >= from && p.total > 0) min = Math.min(min, (p.used / p.total) * 100);
    return Math.max(0, Math.floor((min - 6) / 10) * 10);
  }, [lines, from]);
  const y = (pct: number) => lineBottom - ((pct - lo) / (100 - lo)) * H_LINE;
  const pctOf = (p: Point) => (p.total > 0 ? (p.used / p.total) * 100 : 0);

  const paths = useMemo(() => {
    if (w <= 0) return [];
    return lines.map((l) => {
      // one point before the view so the line enters from the edge
      // the line enters at the left edge where it really is at `from`, so hover readings agree with it there too
      const firstIn = l.points.findIndex((p) => p.t >= from);
      const edge = firstIn > 0 ? pointAt(l.points, from) : null;
      const pts = firstIn < 0 ? [] : [...(edge ? [edge] : []), ...l.points.slice(firstIn)];
      const seg = (filter: (p: Point, i: number) => boolean) => {
        const sel = pts.filter(filter);
        return sel.map((p, i) => `${i ? "L" : "M"}${x(p.t).toFixed(1)},${y(pctOf(p)).toFixed(1)}`).join("");
      };
      const lastRebuilt = pts.reduce((a, p, i) => (p.rebuilt ? i : a), -1);
      const rebuilt = seg((_, i) => i <= lastRebuilt);
      const real = seg((p, i) => !p.rebuilt || i === lastRebuilt);
      const all = seg(() => true);
      const last = pts[pts.length - 1];
      const first = pts[0];
      const area = all && last && first ? `${all}L${x(last.t).toFixed(1)},${lineBottom}L${Math.max(M.left, x(first.t)).toFixed(1)},${lineBottom}Z` : "";
      return { ...l, rebuilt, real, area, last };
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lines, from, now, w, lo]);

  // direct labels at the right end, nudged apart so they never overlap
  const labels = useMemo(() => {
    const ls = paths.filter((p) => p.last).map((p) => ({ id: p.id, name: p.name, color: p.color, y: y(pctOf(p.last!)) }));
    ls.sort((a, b) => a.y - b.y);
    ls.forEach((l, i) => {
      const above = ls[i - 1];
      if (above && l.y - above.y < 15) l.y = above.y + 15;
    });
    return ls;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [paths]);

  const maxFlow = useMemo(() => Math.max(1, ...flows.map((f) => Math.max(f.added, f.removed))), [flows]);
  const fy = (v: number) => (v / maxFlow) * (H_BARS / 2 - 2);
  const bw = Math.max(2, Math.min(18, (bucketMs / Math.max(1, now - from)) * w * 0.62));

  const ticks = useMemo(() => timeTicks(from, now), [from, now]);
  const yTicks = useMemo(() => {
    const step = 100 - lo > 50 ? 25 : 10;
    const out: number[] = [];
    for (let v = 100; v >= lo; v -= step) out.push(v);
    return out;
  }, [lo]);

  const focused = paths.find((p) => p.id === focus);

  // hover: the time under the pointer, snapped to the nearest bucket for the bars
  const onMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    const px = e.clientX - r.left;
    if (px < M.left || px > M.left + w) return setHover(null);
    setHover(from + ((px - M.left) / Math.max(1, w)) * (now - from));
  };
  const hoverFlow = hover === null ? null : flowAt(flows, hover, bucketMs);
  const tip = hover === null ? null : {
    x: x(hover),
    rows: lines
      .map((l) => ({ l, p: pointAt(l.points, hover) }))
      .filter((r) => r.p !== null)
      .map(({ l, p }) => ({ id: l.id, name: l.name, color: l.color, used: p!.used, total: p!.total })),
    rebuilt: lines.find((l) => l.id === focus)?.points.some((p) => p.rebuilt && p.t >= hover) ?? false,
  };

  const [drawn, setDrawn] = useState(drawKey);
  useEffect(() => setDrawn(drawKey), [drawKey]);

  return (
    <div className="tc" ref={ref}>
      {width > 0 && (
        <svg
          className="tc-svg"
          width={width}
          height={height}
          role="img"
          aria-label="Used space over time, per drive, and what was added and removed"
          onPointerMove={onMove}
          onPointerLeave={() => setHover(null)}
        >
          <defs>
            {paths.map((p) => (
              <linearGradient key={p.id} id={`tc-fill-${p.id}`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor={p.color} stopOpacity="0.14" />
                <stop offset="100%" stopColor={p.color} stopOpacity="0" />
              </linearGradient>
            ))}
            <clipPath id="tc-reveal">
              <rect key={drawn} className="tc-reveal" x={M.left} y={0} width={w + M.right} height={height} />
            </clipPath>
          </defs>

          {/* grid: recessive, % full */}
          {yTicks.map((v) => (
            <g key={v}>
              <line className={v === 100 ? "tc-grid is-full" : "tc-grid"} x1={M.left} x2={M.left + w} y1={y(v)} y2={y(v)} />
              <text className="tc-axis" x={M.left - 8} y={y(v)} dy="0.32em" textAnchor="end">
                {v === 100 ? "Full" : `${v}%`}
              </text>
            </g>
          ))}
          {ticks.map((t) => (
            <text key={t.t} className="tc-axis" x={x(t.t)} y={lineBottom + 16} textAnchor="middle">
              {t.label}
            </text>
          ))}

          <g clipPath="url(#tc-reveal)">
            {focused && focused.area && <path className="tc-area" d={focused.area} fill={`url(#tc-fill-${focused.id})`} />}
            {paths.map((p) => (
              <g
                key={p.id}
                className={`tc-line${p.id === focus ? " is-focus" : ""}`}
                style={{ color: p.color }}
                onClick={() => onFocus(p.id)}
              >
                {p.rebuilt && <path className="tc-stroke is-rebuilt" d={p.rebuilt} />}
                {p.real && <path className="tc-stroke" d={p.real} />}
                {/* a wide invisible stroke: easy to click */}
                <path className="tc-hit" d={p.rebuilt + p.real} />
              </g>
            ))}
          </g>

          {/* today: a dot per drive; the focused one pulses once */}
          {paths.map(
            (p) =>
              p.last && (
                <g key={p.id} style={{ color: p.color }} className={p.id === focus ? "tc-now is-focus" : "tc-now"}>
                  <circle className="tc-dot" cx={x(p.last.t)} cy={y(pctOf(p.last))} r={p.id === focus ? 4.5 : 3.5} />
                </g>
              ),
          )}
          {labels.map((l) => (
            <text
              key={l.id}
              className={`tc-label${l.id === focus ? " is-focus" : ""}`}
              x={M.left + w + 10}
              y={l.y}
              dy="0.32em"
              onClick={() => onFocus(l.id)}
            >
              <tspan className="tc-label-mark" fill={l.color}>
                ●
              </tspan>{" "}
              {l.name}
            </text>
          ))}

          {/* what came and went, for the focused drive only */}
          {focused && (
            <text className="tc-bars-title" x={M.left} y={barsTop - 8}>
              <tspan fill={focused.color}>●</tspan> {focused.name} in and out
            </text>
          )}
          <line className="tc-base" x1={M.left} x2={M.left + w} y1={barsMid} y2={barsMid} />
          <text className="tc-axis" x={M.left - 8} y={barsTop + 6} dy="0.32em" textAnchor="end">
            In
          </text>
          <text className="tc-axis" x={M.left - 8} y={barsTop + H_BARS - 6} dy="0.32em" textAnchor="end">
            Out
          </text>
          <g clipPath="url(#tc-reveal)" style={{ color: focused?.color }}>
            {flows.map((f) => {
              const cx = x(f.start + bucketMs / 2);
              const on = hoverFlow?.start === f.start;
              return (
                <g key={f.start} className={`tc-bar${f.rebuilt ? " is-rebuilt" : ""}${on ? " is-on" : ""}`}>
                  <path className="tc-bar-in" d={bar(cx - bw / 2, bw, barsMid - 1, barsMid - 1 - fy(f.added))} />
                  <path className="tc-bar-out" d={bar(cx - bw / 2, bw, barsMid + 1, barsMid + 1 + fy(f.removed))} />
                </g>
              );
            })}
          </g>

          {tip && (
            <g className="tc-cross">
              <line x1={tip.x} x2={tip.x} y1={lineTop} y2={barsTop + H_BARS} />
              {tip.rows.map((r) => (
                <circle key={r.id} cx={tip.x} cy={y((r.used / Math.max(1, r.total)) * 100)} r={3.5} style={{ color: r.color }} />
              ))}
            </g>
          )}
        </svg>
      )}
      {tip && hover !== null && (
        <div className={`tc-tip${tip.x > width - 240 ? " is-left" : ""}`} style={{ left: tip.x }} role="status">
          <div className="tc-tip-date">
            {new Date(hover).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" })}
            {tip.rebuilt && <span className="tc-tip-note"> · rebuilt</span>}
          </div>
          {tip.rows.map((r) => (
            <div key={r.id} className={`tc-tip-row${r.id === focus ? " is-focus" : ""}`}>
              <span className="tc-tip-swatch" style={{ background: r.color }} />
              <span className="tc-tip-name">{r.name}</span>
              <span className="tc-tip-val">
                {formatSize(r.used)} <span className="tc-tip-pct">{Math.round((r.used / Math.max(1, r.total)) * 100)}%</span>
              </span>
            </div>
          ))}
          {hoverFlow && (
            <div className="tc-tip-flow">
              <span className="tc-tip-flow-name">{focused?.name}</span>
              <span>+{formatSize(hoverFlow.added)} in</span>
              <span>−{formatSize(hoverFlow.removed)} out</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
