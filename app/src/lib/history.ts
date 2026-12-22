// Storage history, shaped for the Overview: one line per drive (the rebuilt past joined to the real samples),
// what was added and removed per period, which folders moved, and when a drive fills up at this rate.
import type { DriveHistory, PastMonth } from "../api/types";

export const DAY = 86_400_000;

export type Range = "30d" | "6m" | "1y" | "all";
export const RANGES: { id: Range; label: string; ms: number; bucket: "day" | "week" | "month" }[] = [
  { id: "30d", label: "30 days", ms: 30 * DAY, bucket: "day" },
  { id: "6m", label: "6 months", ms: 182 * DAY, bucket: "week" },
  { id: "1y", label: "1 year", ms: 365 * DAY, bucket: "week" },
  { id: "all", label: "All", ms: Number.POSITIVE_INFINITY, bucket: "week" },
];

export interface Point {
  t: number;
  used: number;
  total: number;
  /** Rebuilt from file dates (before Seek kept track), not measured. */
  rebuilt: boolean;
  /** On a rebuilt point: how the step up to it arrived, per day ([day start, bytes]). */
  days?: [number, number][];
}

const monthBytes = (m: PastMonth) => m.folders.reduce((a, [, b]) => a + b, 0);

/**
 * The line for one drive: measured samples, and before them the past rebuilt from file dates. Every chart and list
 * of the Overview is built from it.
 * The past only counts today's indexed files, so it ends below the real used space (system files, the pagefile,
 * anything deleted since). It is lifted by that gap to meet the first real sample, or `now` when there is none.
 * The service starts the past after the drive's last long quiet stretch; older files are part of the level there.
 */
export function series(h: DriveHistory, past: PastMonth[], now: { t: number; used: number; total: number }): Point[] {
  const real: Point[] = h.fill.map((s) => ({ t: s.timeMs, used: s.used, total: s.total, rebuilt: false }));
  const anchor = real[0] ?? { ...now, rebuilt: false };
  const months = [...past].sort((a, b) => a.monthMs - b.monthMs).filter((m) => m.monthMs < anchor.t);
  if (months.length === 0) return real.length ? real : [anchor];
  const arrived = months.map(monthBytes);
  const lift = anchor.used - arrived.reduce((a, b) => a + b, 0);
  const out: Point[] = [];
  let sum = 0;
  months.forEach((m, i) => {
    out.push({ t: m.monthMs, used: Math.max(0, lift + sum), total: anchor.total, rebuilt: true, days: months[i - 1]?.days });
    sum += arrived[i] ?? 0;
  });
  out.push({ ...anchor, rebuilt: true, days: months[months.length - 1]?.days });
  return real.length ? out.concat(real) : out;
}

/** The value of a line at `t` (the last point at or before it), or null before the line starts. */
export function usedAt(points: Point[], t: number): number | null {
  let v: number | null = null;
  for (const p of points) {
    if (p.t > t) break;
    v = p.used;
  }
  return v;
}

export interface Flow {
  start: number;
  added: number;
  removed: number;
  rebuilt: boolean;
}

/** Local midnight of the day / Monday / first of the month `t` falls in (by the calendar, so a 23 or 25 hour day is still one day). */
export function bucketStart(t: number, bucket: "day" | "week" | "month"): number {
  const d = new Date(t);
  if (bucket === "month") return new Date(d.getFullYear(), d.getMonth(), 1).getTime();
  // weeks start on Monday
  const back = bucket === "day" ? 0 : (d.getDay() + 6) % 7;
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() - back).getTime();
}

/** What went onto and off a drive per day / week / month, from each step of its line. */
export function flows(points: Point[], from: number, bucket: "day" | "week" | "month"): Flow[] {
  const map = new Map<number, Flow>();
  for (let i = 1; i < points.length; i++) {
    const a = points[i - 1]!;
    const b = points[i]!;
    if (b.t < from) continue;
    const d = b.used - a.used;
    // A rebuilt step is a whole month of arrivals: split it by the days the files arrived (else evenly over the
    // buckets it spans), each slice counted in the bucket where it starts.
    const slices: [number, number][] = [];
    const days = b.days ?? [];
    const dayBytes = days.reduce((s, [, v]) => s + v, 0);
    if (b.rebuilt && bucket !== "month" && dayBytes > 0) {
      for (const [t, v] of days) slices.push([t, (d * v) / dayBytes]);
    } else if (b.rebuilt && bucket !== "month" && b.t - a.t > DAY) {
      // by the calendar, not in steps of 24 h: on a 23 or 25 hour day a step lands in the wrong bucket
      for (let t = a.t; t < b.t; ) {
        const next = Math.min(b.t, bucketEnd(bucketStart(t, bucket), bucket));
        slices.push([t, (d * (next - t)) / (b.t - a.t)]);
        t = next;
      }
    } else slices.push([b.t, d]);
    for (const [t, v] of slices) {
      if (t < from) continue;
      const k = bucketStart(t, bucket);
      const f = map.get(k) ?? { start: k, added: 0, removed: 0, rebuilt: b.rebuilt };
      if (v > 0) f.added += v;
      else f.removed -= v;
      f.rebuilt &&= b.rebuilt;
      map.set(k, f);
    }
  }
  return [...map.values()].sort((x, y) => x.start - y.start);
}

export interface Mover {
  path: string;
  delta: number;
  now: number;
  /** The folder's size over the range, oldest first (for a sparkline). */
  trail: number[];
  /** From file dates (no snapshots yet): arrivals only. */
  rebuilt: boolean;
  /** Where `delta` is counted from: the first snapshot, or the first month of arrivals. */
  since: number;
}

/**
 * The folders that grew or shrank most since `from`. Snapshots answer once they reach back to about `from`; until
 * then (Seek kept track for less time than the range) the past's arrivals stand in, so a 6 month view isn't one day.
 */
export function movers(h: DriveHistory, past: PastMonth[], from: number, limit = 5): Mover[] {
  const snaps = h.folders.filter((s) => s.dayMs >= from).sort((a, b) => a.dayMs - b.dayMs);
  const firstSnap = snaps[0];
  const last = snaps[snaps.length - 1];
  if (snaps.length >= 2 && firstSnap && last && firstSnap.dayMs - from <= 2 * DAY) {
    const first = new Map(firstSnap.folders);
    return last.folders
      .filter(([p]) => p !== "")
      .map(([path, now]) => ({
        path,
        now,
        delta: now - (first.get(path) ?? 0),
        trail: snaps.map((s) => s.folders.find(([p]) => p === path)?.[1] ?? 0),
        rebuilt: false,
        since: firstSnap.dayMs,
      }))
      .filter((m) => Math.abs(m.delta) >= 1024 ** 3 / 10)
      .sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta))
      .slice(0, limit);
  }
  const months = past.filter((m) => m.monthMs >= from).sort((a, b) => a.monthMs - b.monthMs);
  const sums = new Map<string, number[]>();
  months.forEach((m, i) => {
    for (const [p, b] of m.folders) {
      if (p === "") continue;
      const arr = sums.get(p) ?? new Array(months.length).fill(0);
      arr[i] += b;
      sums.set(p, arr);
    }
  });
  return [...sums.entries()]
    .map(([path, per]) => {
      let acc = 0;
      const trail = per.map((b) => (acc += b));
      return { path, delta: acc, now: acc, trail, rebuilt: true, since: months[0]?.monthMs ?? from };
    })
    .filter((m) => m.delta > 0)
    .sort((a, b) => b.delta - a.delta)
    .slice(0, limit);
}

/**
 * When a drive is full at the pace of its last 30 measured days: a least-squares line, kept only when it fits well
 * (r² ≥ 0.6), rises, and reaches full within two years.
 */
export function fullBy(points: Point[], now: number): number | null {
  const pts = points.filter((p) => !p.rebuilt && p.t >= now - 30 * DAY);
  if (pts.length < 8) return null;
  const n = pts.length;
  const mx = pts.reduce((a, p) => a + p.t, 0) / n;
  const my = pts.reduce((a, p) => a + p.used, 0) / n;
  let sxy = 0;
  let sxx = 0;
  let syy = 0;
  for (const p of pts) {
    sxy += (p.t - mx) * (p.used - my);
    sxx += (p.t - mx) ** 2;
    syy += (p.used - my) ** 2;
  }
  if (sxx === 0 || syy === 0) return null;
  const slope = sxy / sxx;
  const r2 = (sxy * sxy) / (sxx * syy);
  if (slope <= 0 || r2 < 0.6) return null;
  const end = pts[pts.length - 1]!;
  const t = end.t + (end.total - end.used) / slope;
  return t - now < 730 * DAY ? t : null;
}

/** Days of measured history: the span of the real samples. */
export function measuredDays(h: DriveHistory): number {
  const a = h.fill[0];
  const b = h.fill[h.fill.length - 1];
  return a && b && h.fill.length >= 2 ? (b.timeMs - a.timeMs) / DAY : 0;
}

/** Where a day / week / month bucket ends (calendar-exact, so a daylight-saving change doesn't shift it). */
export function bucketEnd(start: number, bucket: "day" | "week" | "month"): number {
  const d = new Date(start);
  if (bucket === "month") return new Date(d.getFullYear(), d.getMonth() + 1, 1).getTime();
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + (bucket === "day" ? 1 : 7)).getTime();
}

/** "Tue 3 Dec" for a day, "25 Nov – 1 Dec" for a week, "Dec 2026" for a month. */
export function bucketLabel(start: number, bucket: "day" | "week" | "month"): string {
  const fmt = (t: number, o: Intl.DateTimeFormatOptions) => new Date(t).toLocaleDateString(undefined, o);
  if (bucket === "month") return fmt(start, { month: "short", year: "numeric" });
  if (bucket === "day") return fmt(start, { weekday: "short", day: "numeric", month: "short" });
  return `${fmt(start, { day: "numeric", month: "short" })} – ${fmt(bucketEnd(start, bucket) - DAY / 2, { day: "numeric", month: "short" })}`;
}
