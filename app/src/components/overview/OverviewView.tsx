import { useEffect, useMemo, useState } from "react";
import { ArrowDownRight, ArrowUpRight, ChevronRight, Copy, FileX2, FolderX, HardDrive, Sparkles } from "lucide-react";
import { useApi } from "../../api/context";
import type { CleanController } from "../../hooks/useCleanup";
import { useStore } from "../../lib/store";
import type { Device, DriveHistory, PastMonth } from "../../api/types";
import { autoCleaned, likelyLeftovers, suggestionsTotal } from "../../lib/clean";
import { formatRelative, formatSize, lastName, pluralize } from "../../lib/format";
import { pickHeadline, storyScore, type HeadlineInput } from "../../lib/headlines";
import { DAY, RANGES, bucketEnd, bucketLabel, flows, fullBy, measuredDays, movers, series, usedAt, type Range } from "../../lib/history";
import { Segmented } from "../Segmented";
import { DayBars } from "./DayBars";
import { DayPanel } from "./DayPanel";
import { Mover } from "./Mover";
import { TimeChart, type Line } from "./TimeChart";

interface Props {
  /** This PC's own drives that keep history (not other PCs', not network shares). */
  drives: Device[];
  /** Opens a folder of a drive in Space. */
  onOpenFolder: (deviceId: string, path: string) => void;
  onOpenClean: (tab: "suggestions" | "duplicates" | "leftovers") => void;
  /** The Decimator's suggestions, so this row and the tab show one listing and one total. */
  clean: Pick<CleanController, "sugg" | "auto" | "loadSuggestions">;
  /** "Always protect" from the review of picked files. */
  onProtect: (path: string) => Promise<void>;
}

type Mode = "day" | "fill";
const MODES = [
  { id: "day" as const, label: "Day by day" },
  { id: "fill" as const, label: "Fill" },
];

interface Loaded {
  history: DriveHistory;
  past: PastMonth[];
  /** Files left out of the past because their dates can't be right. */
  undated: { bytes: number; files: number };
}

interface FreeUp {
  dupes: number | null;
  dupeGroups: number;
  leftovers: number;
  leftoverCount: number;
  freed: number;
  /** What auto-clean removed in the last 30 days, and how much of it still waits in the Recycle Bin. */
  auto: { cleaned: number; inBin: number };
}

/** The Smart suggestions row: the shared total, and auto-clean's days before it empties the bin. */
interface Smart {
  total: number;
  emptyAfterDays: number;
}

const NO_HISTORY: DriveHistory = { version: 1, fill: [], folders: [], gone: [] };
const NO_PAST = { months: [] as PastMonth[], undatedBytes: 0, undatedFiles: 0 };
const HEADLINE_KEY = "seek.headline";
const RANGE_KEY = "seek.overviewRange";
const MODE_KEY = "seek.overviewMode";

function shortName(d: Device): string {
  // "System (C:)" → "C:"; names without a letter stay whole
  return /\(([A-Z]:)\)/.exec(d.displayName)?.[1] ?? d.displayName;
}

function readRange(): Range {
  try {
    const v = localStorage.getItem(RANGE_KEY);
    return RANGES.some((r) => r.id === v) ? (v as Range) : "6m";
  } catch {
    return "6m";
  }
}

function readMode(): Mode {
  try {
    return localStorage.getItem(MODE_KEY) === "fill" ? "fill" : "day";
  } catch {
    return "day";
  }
}

/** The headline shown today stays all day; a new day avoids yesterday's line. */
function rememberHeadline(input: HeadlineInput) {
  const day = Math.floor(input.now / DAY);
  let saved: { key: string; day: number; prev: string | null } | null = null;
  try {
    saved = JSON.parse(localStorage.getItem(HEADLINE_KEY) ?? "null");
  } catch {
    /* ignore */
  }
  // the same day: the same choice as this morning (avoiding the same earlier line)
  if (saved?.day === day) return pickHeadline(input, saved.prev);
  const h = pickHeadline(input, saved?.key ?? null);
  try {
    localStorage.setItem(HEADLINE_KEY, JSON.stringify({ key: h.key, day, prev: saved?.key ?? null }));
  } catch {
    /* ignore */
  }
  return h;
}

/** The selected drive's used space across the whole band, drawn faintly behind the headline: the page's own data as its backdrop. */
function Ridge({ points, color }: { points: { t: number; used: number; total: number }[]; color: string }) {
  if (points.length < 2) return null;
  const t0 = points[0]!.t;
  const span = points[points.length - 1]!.t - t0 || 1;
  const pct = points.map((p) => (p.total ? p.used / p.total : 0));
  const lo = Math.min(...pct);
  const hi = Math.max(...pct);
  const range = hi - lo || 1;
  const line = points
    .map((p, i) => `${i ? "L" : "M"}${(((p.t - t0) / span) * 1000).toFixed(1)},${(92 - ((pct[i]! - lo) / range) * 62).toFixed(1)}`)
    .join("");
  return (
    <svg className="ov-ridge" viewBox="0 0 1000 100" preserveAspectRatio="none" aria-hidden style={{ color }}>
      <defs>
        <linearGradient id="ov-ridge-fill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="currentColor" stopOpacity="0.16" />
          <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={`${line}L1000,100L0,100Z`} fill="url(#ov-ridge-fill)" />
      <path d={line} fill="none" stroke="currentColor" strokeOpacity="0.45" strokeWidth="1.25" vectorEffect="non-scaling-stroke" />
    </svg>
  );
}

/** Under "Smart suggestions": what auto-clean did this month, else what the tab holds. */
export function smartLine(free: FreeUp | null, smart: Smart | null): string {
  const auto = free?.auto;
  if (auto && auto.cleaned > 0) {
    const bin = auto.inBin > 0 ? `, ${formatSize(auto.inBin)} in the Recycle Bin, emptied after ${pluralize(smart?.emptyAfterDays ?? 14, "day")}` : "";
    return `Auto-clean cleaned ${formatSize(auto.cleaned)} this month${bin}`;
  }
  return "Caches, forgotten files and games";
}

export function OverviewView({ drives, onOpenFolder, onOpenClean, onProtect, clean }: Props) {
  const api = useApi();
  const [data, setData] = useState<Record<string, Loaded>>({});
  const [range, setRangeState] = useState<Range>(readRange);
  const [mode, setModeState] = useState<Mode>(readMode);
  const [focus, setFocusState] = useState<string | null>(null);
  /** Start of the selected bar of Day by day. */
  const [selected, setSelected] = useState<number | null>(null);
  /** Where the selected bar's new files landed, as its panel loaded them (keyed by the bar's start). */
  const [landed, setLanded] = useState<{ start: number; folders: [string, number][] } | null>(null);
  const [free, setFree] = useState<FreeUp | null>(null);
  const sugg = useStore(clean.sugg, (s) => s.data);
  const emptyAfterDays = useStore(clean.auto, (a) => a?.emptyAfterDays ?? 14);
  const smart: Smart | null = sugg ? { total: suggestionsTotal(sugg), emptyAfterDays } : null;
  const now = useMemo(() => Date.now(), []);
  const ids = drives.map((d) => d.id).join(",");

  useEffect(() => {
    let live = true;
    void Promise.all(
      drives.map(async (d) => {
        // one drive that can't give its history must not take the others' lines with it: it shows as having none
        const [history, past] = await Promise.all([
          api.historyGet(d.id, 0).catch((): DriveHistory => NO_HISTORY),
          api.historyPast(d.id).catch(() => NO_PAST),
        ]);
        return [d.id, { history, past: past.months, undated: { bytes: past.undatedBytes, files: past.undatedFiles } }] as const;
      }),
    ).then((rows) => live && setData(Object.fromEntries(rows)), () => undefined);
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, ids]);

  useEffect(() => {
    let live = true;
    void Promise.all([api.cleanScanState(), api.cleanLeftovers(), api.cleanHistory()]).then(
      ([scan, left, hist]) => {
        if (!live) return;
        const monthAgo = Date.now() - 30 * DAY;
        const likely = likelyLeftovers(left);
        setFree({
          dupes: scan.found.length || scan.checkedBytes > 0 ? scan.found.reduce((a, g) => a + g.freeable, 0) : null,
          dupeGroups: scan.found.length,
          leftovers: likely.reduce((a, r) => a + r.size, 0),
          leftoverCount: likely.length,
          freed: hist.filter((h) => (h.binPath || h.deleted) && h.timeMs >= monthAgo && !h.putBackMs).reduce((a, h) => a + h.size, 0),
          auto: autoCleaned(hist, monthAgo),
        });
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [api]);

  // Read once and kept: building the list again would replace the one the tab reviews from.
  useEffect(() => {
    if (clean.sugg.get().status === "idle") clean.loadSuggestions();
  }, [clean]);

  const setMode = (m: Mode) => {
    setModeState(m);
    try {
      localStorage.setItem(MODE_KEY, m);
    } catch {
      /* ignore */
    }
  };
  // another drive or range has other bars: the selection goes
  const setFocus = (id: string) => {
    setFocusState(id);
    setSelected(null);
  };
  const setRange = (r: Range) => {
    setSelected(null);
    setRangeState(r);
    try {
      localStorage.setItem(RANGE_KEY, r);
    } catch {
      /* ignore */
    }
  };

  const spec = RANGES.find((r) => r.id === range)!;

  const lines: (Line & { device: Device; loaded: Loaded })[] = useMemo(
    () =>
      drives
        .map((d, i) => {
          const loaded = data[d.id];
          if (!loaded) return null;
          const points = series(loaded.history, loaded.past, { t: now, used: d.totalBytes - d.freeBytes, total: d.totalBytes });
          return { id: d.id, name: shortName(d), color: `var(--chart-${i % 10})`, points, device: d, loaded };
        })
        .filter((l): l is NonNullable<typeof l> => l !== null),
    [drives, data, now],
  );

  const from = useMemo(() => {
    if (Number.isFinite(spec.ms)) return now - spec.ms;
    const first = Math.min(...lines.map((l) => l.points[0]?.t ?? now));
    return Number.isFinite(first) ? first : now - 365 * DAY;
  }, [spec, lines, now]);

  // One headline input per drive; the Overview leads with the drive whose story is biggest.
  const inputs = useMemo(
    () =>
      lines.map((l) => {
        const days = measuredDays(l.loaded.history);
        const back = now - Math.min(30, Math.max(days, 0)) * DAY;
        const then = usedAt(l.points.filter((p) => !p.rebuilt), back) ?? l.points.find((p) => !p.rebuilt)?.used ?? 0;
        const last = l.points[l.points.length - 1];
        const top = movers(l.loaded.history, l.loaded.past, now - 30 * DAY, 1)[0];
        const input: HeadlineInput = {
          drive: l.name,
          days,
          delta: last ? last.used - then : 0,
          usedPct: last && last.total ? (last.used / last.total) * 100 : 0,
          fullBy: fullBy(l.points, now),
          freed: free?.freed ?? 0,
          topFolder: top && top.delta > 0 ? { name: lastName(top.path).name, delta: top.delta } : null,
          now,
        };
        return { id: l.id, input };
      }),
    [lines, now, free],
  );

  const lead = useMemo(() => [...inputs].sort((a, b) => storyScore(b.input) - storyScore(a.input))[0], [inputs]);
  const focusId = focus && lines.some((l) => l.id === focus) ? focus : (lead?.id ?? lines[0]?.id ?? "");
  const focused = lines.find((l) => l.id === focusId);
  const focusedInput = inputs.find((i) => i.id === focusId)?.input;
  const headline = useMemo(() => (lead ? rememberHeadline(lead.input) : null), [lead]);

  const fl = useMemo(() => (focused ? flows(focused.points, from, spec.bucket) : []), [focused, from, spec.bucket]);
  const bucketMs = spec.bucket === "day" ? DAY : spec.bucket === "week" ? 7 * DAY : 30.4 * DAY;
  const moved = useMemo(() => (focused ? movers(focused.loaded.history, focused.loaded.past, from) : []), [focused, from]);
  const firstGrowing = moved.find((m) => m.delta > 0)?.path;
  const selFlow = mode === "day" && selected !== null ? (fl.find((f) => f.start === selected) ?? null) : null;
  // The lists below follow the chart: the selected bar when there is one, else the whole range.
  const selEnd = selFlow ? bucketEnd(selFlow.start, spec.bucket) : now + 1;
  const gone = useMemo(
    () =>
      lines
        .flatMap((l) => l.loaded.history.gone.map((g) => ({ ...g, drive: l.name })))
        .filter((g) => g.seenMs >= (selFlow?.start ?? from) && g.seenMs < selEnd)
        .sort((a, b) => b.seenMs - a.seenMs)
        .slice(0, 6),
    [lines, from, selFlow, selEnd],
  );
  const period = selFlow
    ? bucketLabel(selFlow.start, spec.bucket)
    : `since ${new Date(from).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" })}`;
  const weekFolders = selFlow && landed?.start === selFlow.start ? landed.folders : null;
  const inRange = (() => {
    if (!focused) return null;
    const real = focused.points;
    const a = usedAt(real, from) ?? real[0]?.used;
    const b = real[real.length - 1]?.used;
    return a !== undefined && b !== undefined ? b - a : null;
  })();

  if (drives.length === 0) {
    return (
      <div className="ov ov-empty">
        <HardDrive size={28} strokeWidth={1.5} />
        <p>No drives on this PC to keep track of yet.</p>
      </div>
    );
  }

  const today = new Date(now).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" });

  return (
    <div className="ov" data-ready={lines.length > 0} style={{ ["--ov-tint" as string]: focused?.color ?? "var(--accent)" }}>
      <div className="ov-band">
      {focused && <Ridge key={focused.id} points={focused.points} color={focused.color} />}
      <header className="ov-head ov-in">
        <p className="ov-date">{today}</p>
        <h1 className="ov-headline" key={headline?.key}>
          {headline?.text ?? " "}
        </h1>
        {focused && focusedInput && (
          <p className="ov-facts">
            <span>
              <strong>{focused.device.displayName}</strong> · {formatSize(focused.device.totalBytes - focused.device.freeBytes)} of{" "}
              {formatSize(focused.device.totalBytes)} used
            </span>
            {focusedInput.days >= 3 && (
              <span className={focusedInput.delta >= 0 ? "ov-up" : "ov-down"}>
                {focusedInput.delta >= 0 ? <ArrowUpRight size={13} /> : <ArrowDownRight size={13} />}
                {formatSize(Math.abs(focusedInput.delta))} in {Math.min(30, Math.round(focusedInput.days))} days
              </span>
            )}
            {focusedInput.fullBy !== null && !(headline?.key.startsWith("filling") && focusId === lead?.id) && (
              <span>
                Full around{" "}
                {new Date(focusedInput.fullBy).toLocaleDateString(undefined, { month: "long", year: "numeric" })} at this pace
              </span>
            )}
          </p>
        )}
      </header>

      <div className="ov-tabs ov-in" role="radiogroup" aria-label="Drive">
        {lines.map((l) => {
          const used = l.device.totalBytes - l.device.freeBytes;
          const pct = l.device.totalBytes ? (used / l.device.totalBytes) * 100 : 0;
          return (
            <button
              key={l.id}
              type="button"
              role="radio"
              aria-checked={l.id === focusId}
              className={`ov-tab${l.id === focusId ? " is-on" : ""}`}
              style={{ ["--drive" as string]: l.color }}
              onClick={() => setFocus(l.id)}
            >
              <span className="ov-tab-top">
                <span className="ov-tab-name">{l.device.displayName}</span>
                <span className="ov-tab-pct">{Math.round(pct)}%</span>
              </span>
              <span className="ov-tab-meter">
                <span style={{ width: `${pct}%` }} />
              </span>
              <span className="ov-tab-sub">
                {formatSize(used)} of {formatSize(l.device.totalBytes)}
              </span>
            </button>
          );
        })}
      </div>
      </div>

      <div className="ov-sheet">
      <section className="ov-sec ov-in">
        <div className="ov-sec-head">
          <div>
            <h2 className="ov-sec-title">{mode === "day" ? "Day by day" : "Used space"}</h2>
            <p className="ov-sec-sub">
              {inRange !== null && focused && (
                <>
                  {focused.name} {inRange >= 0 ? "grew" : "shrank"} {formatSize(Math.abs(inRange))} in this view
                  {" · "}
                </>
              )}
              <span className="ov-legend-dash" /> rebuilt from file dates
              {mode === "fill" && focused && focused.loaded.undated.bytes > 0 && (
                <span
                  className="ov-undated"
                  title={`${pluralize(focused.loaded.undated.files, "file")} on ${focused.name} have a date that can't be right (before 1990 or in the future), so Seek can't tell when they arrived. They are left out of the bars and the line before tracking began.`}
                >
                  {" · "}
                  {formatSize(focused.loaded.undated.bytes)} with unknown dates left out
                </span>
              )}
            </p>
          </div>
          <div className="ov-switches">
            <Segmented items={MODES} value={mode} onChange={setMode} label="Chart" kind="radio" className="is-small" />
            <Segmented items={RANGES.map((r) => ({ id: r.id, label: r.label }))} value={range} onChange={setRange} label="Range" kind="radio" className="is-small" />
          </div>
        </div>
        {lines.length > 0 && mode === "day" && focused ? (
          <>
            <DayBars
              name={focused.name}
              color={focused.color}
              flows={fl}
              bucket={spec.bucket}
              bucketMs={bucketMs}
              from={from}
              now={now}
              drawKey={`${range}|${focused.id}`}
              undated={focused.loaded.undated}
              selected={selFlow?.start ?? null}
              onSelect={setSelected}
            />
            {selFlow && (
              <DayPanel
                key={`${focused.id}|${selFlow.start}`}
                deviceId={focused.id}
                flow={selFlow}
                bucket={spec.bucket}
                onFolders={(folders) => setLanded({ start: selFlow.start, folders })}
                onProtect={onProtect}
              />
            )}
          </>
        ) : lines.length > 0 ? (
          <TimeChart
            lines={lines}
            focus={focusId}
            onFocus={setFocus}
            flows={fl}
            bucketMs={bucketMs}
            from={from}
            now={now}
            drawKey={`${range}`}
          />
        ) : (
          <div className="ov-chart-wait" />
        )}
      </section>

      <div className="ov-cols ov-in">
        <section className="ov-sec">
          <h2 className="ov-sec-title">Where it went</h2>
          <p className="ov-sec-sub">{focused ? `${focused.device.displayName}, ${period}` : ""}</p>
          {selFlow && focused ? (
            weekFolders === null ? (
              <p className="ov-none">Looking at that {spec.bucket}…</p>
            ) : weekFolders.length === 0 ? (
              <p className="ov-none">No new files found. Files already there may have grown.</p>
            ) : (
              <ul className="ov-list">
                {weekFolders.map(([path, bytes], i) => (
                  <Mover
                    key={`${focused.id}|${selFlow.start}|${path}`}
                    deviceId={focused.id}
                    path={path}
                    delta={bytes}
                    color={focused.color}
                    from={selFlow.start}
                    to={selEnd}
                    startOpen={i === 0}
                    onOpenFolder={onOpenFolder}
                  />
                ))}
              </ul>
            )
          ) : moved.length === 0 ? (
            <p className="ov-none">Nothing moved much.</p>
          ) : (
            <ul className="ov-list">
              {focused &&
                moved.map((m) => (
                  <Mover
                    key={`${focused.id}|${m.path}`}
                    deviceId={focused.id}
                    path={m.path}
                    delta={m.delta}
                    trail={m.trail}
                    color={focused.color}
                    from={m.since}
                    startOpen={m.path === firstGrowing}
                    onOpenFolder={onOpenFolder}
                  />
                ))}
            </ul>
          )}
          {!selFlow && moved[0]?.rebuilt && <p className="ov-foot">From file dates: what arrived, not what left.</p>}
        </section>

        <section className="ov-sec">
          <h2 className="ov-sec-title">Big files that left</h2>
          <p className="ov-sec-sub">100 MB and up, on every drive, {period}</p>
          {gone.length === 0 ? (
            <p className="ov-none">{selFlow ? "None that big left then." : "No big files gone in this view."}</p>
          ) : (
            <ul className="ov-list">
              {gone.map((g) => {
                const n = lastName(g.path);
                return (
                  <li key={g.path + g.seenMs} className="ov-row is-static" title={g.path}>
                    <FileX2 size={15} strokeWidth={1.75} className="ov-row-icon" />
                    <span className="ov-row-main">
                      <span className="ov-row-name">{n.name}</span>
                      <span className="ov-row-path">
                        {g.drive} · {formatRelative(g.seenMs, now)}
                      </span>
                    </span>
                    <span className="ov-row-val">{formatSize(g.size)}</span>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      </div>

        <section className="ov-sec ov-free ov-in">
          <div>
            <h2 className="ov-sec-title">Free up space</h2>
            <p className="ov-sec-sub">
              {free && free.freed > 0 ? `You freed ${formatSize(free.freed)} in the last 30 days` : "What the Decimator found"}
            </p>
          </div>
          <ul className="ov-list">
            <li>
              <button type="button" className="ov-row" onClick={() => onOpenClean("duplicates")}>
                <Copy size={15} strokeWidth={1.75} className="ov-row-icon" />
                <span className="ov-row-main">
                  <span className="ov-row-name">Duplicate copies</span>
                  <span className="ov-row-path">
                    {free?.dupes == null ? "Not scanned yet" : `${free.dupeGroups} groups`}
                  </span>
                </span>
                <span className="ov-row-val">{free?.dupes == null ? "Find" : formatSize(free.dupes)}</span>
                <ChevronRight size={14} className="ov-row-go" />
              </button>
            </li>
            <li>
              <button type="button" className="ov-row" onClick={() => onOpenClean("leftovers")}>
                <FolderX size={15} strokeWidth={1.75} className="ov-row-icon" />
                <span className="ov-row-main">
                  <span className="ov-row-name">Leftovers</span>
                  <span className="ov-row-path">{free ? `${free.leftoverCount} folders from removed apps` : "…"}</span>
                </span>
                <span className="ov-row-val">{free ? formatSize(free.leftovers) : ""}</span>
                <ChevronRight size={14} className="ov-row-go" />
              </button>
            </li>
            <li>
              <button type="button" className="ov-row" onClick={() => onOpenClean("suggestions")}>
                <Sparkles size={15} strokeWidth={1.75} className="ov-row-icon" />
                <span className="ov-row-main">
                  <span className="ov-row-name">Smart suggestions</span>
                  <span className="ov-row-path">{smartLine(free, smart)}</span>
                </span>
                <span className="ov-row-val">{smart ? (smart.total > 0 ? formatSize(smart.total) : "Clean") : ""}</span>
                <ChevronRight size={14} className="ov-row-go" />
              </button>
            </li>
          </ul>
        </section>
      </div>
    </div>
  );
}
