import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type WheelEvent } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { formatSize, pluralize } from "../../lib/format";
import { bucketLabel, type Flow } from "../../lib/history";
import { bar, timeTicks, useWidth } from "./TimeChart";

interface Props {
  name: string;
  /** CSS colour of the drive (a `--chart-N` token). */
  color: string;
  flows: Flow[];
  bucket: "day" | "week" | "month";
  bucketMs: number;
  from: number;
  now: number;
  /** Changes when the range or drive changes: the bars draw in again and the window goes back to today. */
  drawKey: string;
  /** Files whose arrival date can't be right: drawn as one "No date" bar after the others. */
  undated: { bytes: number; files: number };
  /** Start of the selected bucket. */
  selected: number | null;
  /** The bucket's start, or null to clear it. */
  onSelect: (start: number | null) => void;
}

const GB = 1024 ** 3;
const H = 220;
const M = { top: 26, right: 16, bottom: 24, left: 56 };
/** Room for the "No date" bar, apart from the dated ones. */
const UNDATED_W = 72;
/** Scrolled pixels that move the window by one bar. */
const WHEEL_STEP = 40;

/** A round step (1, 2, 5 x 10^n GB) that puts at most two gridlines on a side. */
function niceStep(max: number): number {
  const raw = Math.max(max, 0.1 * GB) / GB / 2;
  const p = 10 ** Math.floor(Math.log10(raw));
  const m = raw / p;
  return (m <= 1 ? 1 : m <= 2 ? 2 : m <= 5 ? 5 : 10) * p * GB;
}

function shortDate(t: number, withYear: boolean): string {
  return new Date(t).toLocaleDateString(undefined, withYear ? { day: "numeric", month: "short", year: "numeric" } : { day: "numeric", month: "short" });
}

/**
 * What came onto and went off one drive per day or week: bars up and down around a zero line. A long range shows
 * a window of bars (about six months of weeks, a month of days) that moves with Earlier / Later or a sideways scroll.
 */
export function DayBars({ name, color, flows, bucket, bucketMs, from, now, drawKey, undated, selected, onSelect }: Props) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const [hover, setHover] = useState<number | "undated" | null>(null);
  /** End of the window; null follows today. */
  const [endAt, setEndAt] = useState<number | null>(null);
  const wheel = useRef(0);
  const els = useRef<(SVGGElement | null)[]>([]);
  const hasUndated = undated.bytes > 0;
  const w = Math.max(0, width - M.left - M.right - (hasUndated ? UNDATED_W : 0));

  useEffect(() => setEndAt(null), [drawKey]);

  const first = flows[0]?.start ?? from;
  const last = flows[flows.length - 1]?.start ?? now;
  const t0 = Math.min(from, first);
  const t1 = Math.max(now, last + bucketMs);
  const span = (bucket === "day" ? 31 : 26) * bucketMs;
  const paged = t1 - t0 > span * 1.05;
  const wEnd = paged ? Math.min(t1, Math.max(t0 + span, endAt ?? t1)) : t1;
  const wStart = paged ? wEnd - span : t0;
  const step = (bucket === "day" ? 7 : 4) * bucketMs; // a week of days, about a month of weeks
  const move = (by: number) => setEndAt(Math.min(t1, Math.max(t0 + span, wEnd + by)));

  const shown = useMemo(
    () => flows.filter((f) => f.start + bucketMs / 2 >= wStart && f.start + bucketMs / 2 <= wEnd),
    [flows, bucketMs, wStart, wEnd],
  );

  const x = (t: number) => M.left + ((t - wStart) / Math.max(1, wEnd - wStart)) * w;
  const pitch = (bucketMs / Math.max(1, wEnd - wStart)) * w;
  const bw = Math.max(1.5, Math.min(26, pitch * 0.72, pitch - 2));

  // The scale fits the bars on screen, so one huge week elsewhere doesn't flatten them.
  const { zero, scale, ticks } = useMemo(() => {
    const up = Math.max(GB / 10, ...shown.map((f) => f.added));
    const down = Math.max(up * 0.12, ...shown.map((f) => f.removed));
    const k = H / (up + down);
    const s = niceStep(Math.max(up, down));
    const grid: number[] = [];
    for (let v = s; v <= up; v += s) grid.push(v);
    for (let v = s; v <= down; v += s) grid.push(-v);
    return { zero: M.top + up * k, scale: k, ticks: grid };
  }, [shown]);

  const biggest = useMemo(() => {
    let at = -1;
    shown.forEach((f, i) => {
      if (f.added > 0 && (at < 0 || f.added > shown[at]!.added)) at = i;
    });
    return at;
  }, [shown]);

  const xTicks = useMemo(() => timeTicks(wStart, wEnd), [wStart, wEnd]);
  const selIndex = shown.findIndex((f) => f.start === selected);
  const tabbable = selIndex >= 0 ? selIndex : shown.length - 1;
  const height = M.top + H + M.bottom;

  const toggle = (f: Flow) => onSelect(selected === f.start ? null : f.start);
  const onKey = (e: KeyboardEvent, i: number) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      toggle(shown[i]!);
    } else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      const right = e.key === "ArrowRight";
      const next = i + (right ? 1 : -1);
      // at an edge of the window, the window moves one bar instead
      if (next < 0 || next >= shown.length) move(right ? bucketMs : -bucketMs);
      else els.current[next]?.focus();
    }
  };
  const onWheel = (e: WheelEvent) => {
    if (!paged) return;
    const d = Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.shiftKey ? e.deltaY : 0;
    if (!d) return;
    wheel.current += d;
    const bars = Math.trunc(wheel.current / WHEEL_STEP);
    if (bars) {
      wheel.current -= bars * WHEEL_STEP;
      move(bars * bucketMs);
    }
  };

  const hf = typeof hover === "number" ? (shown[hover] ?? null) : null;
  const ux = M.left + w + UNDATED_W / 2;
  const tipX = hover === "undated" ? ux : hf ? x(hf.start + bucketMs / 2) : 0;
  const upMax = (zero - M.top) / scale;
  const undatedH = Math.max(2, Math.min(undated.bytes, upMax) * scale);
  const undatedText = `No date: ${pluralize(undated.files, "file")}, ${formatSize(undated.bytes)}. Their dates can't be right (before 1990 or in the future), so they can't go on a day.`;

  return (
    <div className="tc dd" ref={ref} onWheel={onWheel}>
      {width > 0 && (
        <svg
          className={`tc-svg dd-svg${selected !== null ? " has-sel" : ""}`}
          width={width}
          height={height}
          role="group"
          aria-label={`${name}: space added and removed per ${bucket}`}
          onPointerLeave={() => setHover(null)}
        >
          <defs>
            <clipPath id="dd-reveal">
              <rect key={drawKey} className="tc-reveal" x={M.left} y={0} width={w + M.right} height={height} />
            </clipPath>
          </defs>

          {ticks.map((v) => (
            <g key={v}>
              <line className="tc-grid" x1={M.left} x2={M.left + w} y1={zero - v * scale} y2={zero - v * scale} />
              <text className="tc-axis" x={M.left - 8} y={zero - v * scale} dy="0.32em" textAnchor="end">
                {v > 0 ? "+" : "−"}
                {formatSize(Math.abs(v))}
              </text>
            </g>
          ))}
          <line className="tc-base" x1={M.left} x2={M.left + w} y1={zero} y2={zero} />
          <text className="tc-axis" x={M.left - 8} y={zero} dy="0.32em" textAnchor="end">
            0
          </text>
          {xTicks.map((t) => (
            <text key={t.t} className="tc-axis" x={x(t.t)} y={M.top + H + 16} textAnchor="middle">
              {t.label}
            </text>
          ))}

          <g clipPath="url(#dd-reveal)" style={{ color }}>
            {shown.map((f, i) => {
              const cx = x(f.start + bucketMs / 2);
              const on = hover === i;
              const sel = f.start === selected;
              const upH = f.added > 0 ? Math.max(2, f.added * scale) : 0;
              const downH = f.removed > 0 ? Math.max(2, f.removed * scale) : 0;
              return (
                <g
                  key={f.start}
                  ref={(el) => {
                    els.current[i] = el;
                  }}
                  className={`dd-bar${f.rebuilt ? " is-rebuilt" : ""}${on ? " is-on" : ""}${sel ? " is-sel" : ""}`}
                  role="button"
                  tabIndex={i === tabbable ? 0 : -1}
                  aria-pressed={sel}
                  aria-label={`${bucketLabel(f.start, bucket)}: ${formatSize(f.added)} added, ${formatSize(f.removed)} removed`}
                  onPointerEnter={() => setHover(i)}
                  onFocus={() => setHover(i)}
                  onBlur={() => setHover((h) => (h === i ? null : h))}
                  onClick={() => toggle(f)}
                  onKeyDown={(e) => onKey(e, i)}
                >
                  <rect className="dd-hit" x={cx - Math.max(bw, pitch) / 2} y={M.top} width={Math.max(bw, pitch)} height={H} />
                  <path className="tc-bar-in" d={bar(cx - bw / 2, bw, zero - 1, zero - 1 - upH)} />
                  <path className="tc-bar-out" d={bar(cx - bw / 2, bw, zero + 1, zero + 1 + downH)} />
                </g>
              );
            })}
            {biggest >= 0 && (
              <text
                className="dd-peak"
                x={Math.max(M.left + 24, Math.min(M.left + w - 24, x(shown[biggest]!.start + bucketMs / 2)))}
                y={zero - 1 - Math.max(2, shown[biggest]!.added * scale) - 6}
                textAnchor="middle"
              >
                +{formatSize(shown[biggest]!.added)}
              </text>
            )}
          </g>

          {hasUndated && (
            <g
              className={`dd-undated${hover === "undated" ? " is-on" : ""}`}
              role="img"
              tabIndex={0}
              aria-label={undatedText}
              onPointerEnter={() => setHover("undated")}
              onFocus={() => setHover("undated")}
              onBlur={() => setHover((h) => (h === "undated" ? null : h))}
            >
              <line className="dd-undated-rule" x1={M.left + w + 8} x2={M.left + w + 8} y1={M.top} y2={M.top + H} />
              <rect className="dd-hit" x={ux - UNDATED_W / 2 + 12} y={M.top} width={UNDATED_W - 16} height={H} />
              <path className="dd-undated-bar" d={bar(ux - 9, 18, zero - 1, zero - 1 - undatedH)} />
              <text className="dd-peak" x={ux} y={zero - 1 - undatedH - 6} textAnchor="middle">
                +{formatSize(undated.bytes)}
              </text>
              <text className="tc-axis" x={ux} y={M.top + H + 16} textAnchor="middle">
                No date
              </text>
            </g>
          )}
        </svg>
      )}
      {width > 0 && flows.length === 0 && <p className="dd-empty">Nothing changed on this drive in this view yet.</p>}
      {(hf || hover === "undated") && (
        <div className={`tc-tip${tipX > width - 240 ? " is-left" : ""}`} style={{ left: tipX }} role="status">
          {hover === "undated" ? (
            <>
              <div className="tc-tip-date">No date</div>
              <div className="tc-tip-row is-focus">
                <span className="tc-tip-name">{pluralize(undated.files, "file")}</span>
                <span className="tc-tip-val">{formatSize(undated.bytes)}</span>
              </div>
              <p className="dd-tip-note">Dated before 1990 or in the future, so Seek can't tell when they arrived.</p>
            </>
          ) : (
            hf && (
              <>
                <div className="tc-tip-date">
                  {bucketLabel(hf.start, bucket)}
                  {hf.rebuilt && <span className="tc-tip-note"> · rebuilt</span>}
                </div>
                <div className="tc-tip-row is-focus">
                  <span className="tc-tip-name">In</span>
                  <span className="tc-tip-val">+{formatSize(hf.added)}</span>
                </div>
                <div className="tc-tip-row is-focus">
                  <span className="tc-tip-name">Out</span>
                  <span className="tc-tip-val">−{formatSize(hf.removed)}</span>
                </div>
              </>
            )
          )}
        </div>
      )}
      {paged && (
        <div className="dd-pager">
          <button type="button" className="dd-page" aria-label="Earlier" title="Earlier" disabled={wStart <= t0} onClick={() => move(-step)}>
            <ChevronLeft size={15} />
          </button>
          <span className="dd-page-span tnum">
            {shortDate(wStart, new Date(wStart).getFullYear() !== new Date(wEnd).getFullYear())} – {shortDate(wEnd - 1, true)}
          </span>
          <button type="button" className="dd-page" aria-label="Later" title="Later" disabled={wEnd >= t1} onClick={() => move(step)}>
            <ChevronRight size={15} />
          </button>
        </div>
      )}
    </div>
  );
}
