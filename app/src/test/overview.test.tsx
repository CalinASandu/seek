import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeAll, describe, expect, it } from "vitest";
import { App } from "../App";
import { createMockApi } from "../api/mock";
import type { DayFiles, PrepareRequest, SeekApi } from "../api/types";
import { pickHeadline, type HeadlineInput } from "../lib/headlines";
import { flows, movers, series } from "../lib/history";

const GB = 1024 ** 3;
const DAY = 86_400_000;
const NOW = Date.UTC(2026, 11, 8, 12);

const input = (over: Partial<HeadlineInput> = {}): HeadlineInput => ({
  drive: "C:",
  days: 40,
  delta: 31 * GB,
  usedPct: 75,
  fullBy: null,
  freed: 0,
  topFolder: null,
  now: NOW,
  ...over,
});

describe("headlines", () => {
  it("never repeats the line it was told was shown last", () => {
    const first = pickHeadline(input());
    for (let i = 0; i < 5; i++) expect(pickHeadline(input(), first.key).key).not.toBe(first.key);
  });

  it("stays plain for a drive with under 3 days of history", () => {
    const h = pickHeadline(input({ days: 1, delta: 80 * GB }));
    expect(h.key.startsWith("new:")).toBe(true);
    expect(h.text).not.toMatch(/GB/);
  });

  it("only uses numbers from its input", () => {
    const h = pickHeadline(input({ delta: 31 * GB, topFolder: { name: "Downloads", delta: 20 * GB } }));
    expect(h.text).toContain("31 GB");
    expect(h.text).toContain("Downloads");
    const nums = h.text.match(/\d+(\.\d+)?/g) ?? [];
    for (const n of nums) expect(["31"]).toContain(n);
  });

  it("leads with a full drive over a busy one", () => {
    expect(pickHeadline(input({ usedPct: 93, delta: 50 * GB })).key.startsWith("full:")).toBe(true);
  });
});

describe("history lines", () => {
  it("lifts the rebuilt past to meet the first real sample and never goes below zero", () => {
    const pts = series(
      { version: 1, fill: [{ timeMs: NOW - 10 * DAY, used: 300 * GB, total: 476 * GB }], folders: [], gone: [] },
      [
        { monthMs: NOW - 90 * DAY, folders: [["C:\\a", 100 * GB]] },
        { monthMs: NOW - 60 * DAY, folders: [["C:\\a", 50 * GB]] },
      ],
      { t: NOW, used: 310 * GB, total: 476 * GB },
    );
    const rebuilt = pts.filter((p) => p.rebuilt);
    expect(rebuilt[rebuilt.length - 1]!.used).toBe(300 * GB);
    expect(rebuilt.every((p) => p.used >= 0)).toBe(true);
    expect(pts[pts.length - 1]!.rebuilt).toBe(false);
  });

  it("counts a drop as removed and a rise as added", () => {
    const f = flows(
      [
        { t: NOW - 2 * DAY, used: 100, total: 1000, rebuilt: false },
        { t: NOW - DAY, used: 160, total: 1000, rebuilt: false },
        { t: NOW, used: 120, total: 1000, rebuilt: false },
      ],
      0,
      "month",
    );
    expect(f.reduce((a, x) => a + x.added, 0)).toBe(60);
    expect(f.reduce((a, x) => a + x.removed, 0)).toBe(40);
  });

  it("uses file dates for Where it went until the snapshots reach back over the range", () => {
    const snap = (dayMs: number, appdata: number) => ({ dayMs, folders: [["C:\\Users\\me\\AppData", appdata]] as [string, number][] });
    const h = { version: 1, fill: [], folders: [snap(NOW - DAY, 100 * GB), snap(NOW, 100.3 * GB)], gone: [] };
    const past = [
      { monthMs: NOW - 150 * DAY, folders: [["C:\\Users\\me\\AppData", 90 * GB]] as [string, number][] },
      { monthMs: NOW - 20 * DAY, folders: [["C:\\Users\\me\\AppData", 50 * GB]] as [string, number][] },
    ];
    // six months, one day of snapshots: the arrivals answer, counted from the first month in the range
    const wide = movers(h, past, NOW - 182 * DAY)[0]!;
    expect(wide).toMatchObject({ delta: 140 * GB, rebuilt: true, since: NOW - 150 * DAY });
    // a range the snapshots cover: their own change, counted from the first snapshot
    const near = movers(h, past, NOW - DAY)[0]!;
    expect(near.rebuilt).toBe(false);
    expect(near.since).toBe(NOW - DAY);
    expect(near.delta).toBeCloseTo(0.3 * GB, -3);
  });

  it("puts a rebuilt month's bytes in the weeks the files arrived, not where the step ends", () => {
    const dec1 = new Date(2026, 11, 1).getTime();
    const dec7 = new Date(2026, 11, 7).getTime(); // a Monday
    const day = (n: number) => dec1 + (n - 1) * DAY + 3 * 3600_000;
    const pts = [
      { t: dec1, used: 0, total: 1000, rebuilt: true },
      { t: dec7 + DAY + 20 * 3600_000, used: 130, total: 1000, rebuilt: true, days: [[day(2), 30], [day(6), 80], [day(8), 20]] as [number, number][] },
    ];
    const weeks = flows(pts, 0, "week");
    expect(weeks.find((w) => w.start === dec7)?.added).toBe(20);
    expect(weeks.find((w) => w.start === dec7 - 7 * DAY)?.added).toBe(110);
    // without days, an even spread still lands each slice where it starts
    const even = flows([pts[0]!, { ...pts[1]!, days: undefined }], 0, "week");
    expect(even.find((w) => w.start === dec7)!.added).toBeLessThan(40);
  });
});

describe("Overview", () => {
  it("opens first and shows a headline, drives and the chart", async () => {
    sessionStorage.clear();
    render(<App api={createMockApi()} />);
    expect(await screen.findByRole("radio", { name: "Overview", checked: true })).toBeInTheDocument();
    await waitFor(() => expect(document.querySelector(".ov-headline")?.textContent?.trim().length).toBeGreaterThan(10));
    expect(screen.getByRole("radiogroup", { name: "Drive" })).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/NaN|undefined|Infinity/);
  });

  it("handles drives with no history at all", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const api: SeekApi = {
      ...base,
      historyGet: async () => ({ version: 1, fill: [], folders: [], gone: [] }),
      historyPast: async () => ({ months: [], undatedBytes: 0, undatedFiles: 0 }),
    };
    render(<App api={api} />);
    await waitFor(() => expect(document.querySelectorAll(".ov-tab").length).toBeGreaterThan(0));
    expect(document.body.textContent).not.toMatch(/NaN|undefined|Infinity/);
    expect(screen.getByText("Nothing moved much.")).toBeInTheDocument();
  });

  it("counts the same leftovers as the Leftovers tab, not folders of apps still in use", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const rows = await base.cleanLeftovers();
    const inUse = { ...rows[0]!, path: "C:\\Users\\x\\AppData\\Local\\BigApp", size: 60 * GB, level: "probablyInUse" as const };
    const api: SeekApi = { ...base, cleanLeftovers: async () => [...rows, inUse] };
    render(<App api={api} />);
    const likely = rows.filter((r) => r.level !== "probablyInUse");
    expect(await screen.findByText(`${likely.length} folders from removed apps`)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/6\d GB/);
  });

  it("says how much was left out for dates that can't be right", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const api: SeekApi = {
      ...base,
      historyPast: async (id) => ({ ...(await base.historyPast(id)), undatedBytes: 2 * GB, undatedFiles: 30 }),
    };
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 900 });
    localStorage.setItem("seek.overviewMode", "day");
    render(<App api={api} />);
    // the bars: one "No date" bar after the dated ones
    expect(await screen.findByRole("img", { name: /^No date: 30 files, 2 GB/ })).toBeInTheDocument();
    // Fill: a note under the title instead
    fireEvent.click(screen.getByRole("radio", { name: "Fill" }));
    const note = await screen.findByText(/2 GB with unknown dates left out/);
    expect(note.closest("[title]")?.getAttribute("title")).toMatch(/30 files .*before 1990 or in the future/);
  });
});

describe("Day by day", () => {
  // jsdom has no layout: the chart draws once it has a width
  beforeAll(() => {
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 900 });
  });
  const noBadText = () => expect(document.body.textContent).not.toMatch(/NaN|undefined|Infinity/);
  const bars = () => screen.findAllByRole("button", { name: /added, .* removed/ });

  function spied() {
    const base = createMockApi();
    const days: DayFiles[] = [];
    const prepared: PrepareRequest[] = [];
    const inside: (number | undefined)[][] = [];
    const api: SeekApi = {
      ...base,
      historyInside: (deviceId, path, fromMs, toMs) => {
        inside.push([fromMs, toMs]);
        return base.historyInside(deviceId, path, fromMs, toMs);
      },
      historyDay: async (...a) => {
        const d = await base.historyDay(...a);
        days.push(d);
        return d;
      },
      cleanPrepare: (req) => {
        prepared.push(req);
        return base.cleanPrepare(req);
      },
    };
    return { api, days, prepared, inside };
  }

  it("starts on Day by day and remembers the switch", async () => {
    sessionStorage.clear();
    render(<App api={createMockApi()} />);
    const sw = await screen.findByRole("radiogroup", { name: "Chart" });
    expect(within(sw).getByRole("radio", { name: "Day by day", checked: true })).toBeInTheDocument();
    expect(await bars()).not.toHaveLength(0);
    fireEvent.click(within(sw).getByRole("radio", { name: "Fill" }));
    expect(localStorage.getItem("seek.overviewMode")).toBe("fill");
    expect(screen.getByRole("heading", { name: "Used space" })).toBeInTheDocument();
    expect(screen.queryAllByRole("button", { name: /added, .* removed/ })).toHaveLength(0);
    noBadText();
  });

  it("opens a bar's files and sends the two ticked ones to the review as picked", async () => {
    sessionStorage.clear();
    const { api, days, prepared, inside } = spied();
    render(<App api={api} />);
    const all = await bars();
    fireEvent.click(all[all.length - 1]!);
    expect(await screen.findByText("Biggest new files")).toBeInTheDocument();
    // Where it went now follows the bar: its subtitle names the bar, not the range
    expect(screen.getByText("Where it went").nextElementSibling?.textContent).toMatch(/ – /);
    expect(screen.getByRole("button", { pressed: true, name: /added, .* removed/ })).toBeInTheDocument();

    // the first folder opens by itself, looking only inside that bar's window
    await waitFor(() => expect(inside.some(([, to]) => to !== undefined)).toBe(true));
    const [from, to] = inside.find(([, t]) => t !== undefined)!;
    expect(to! - from!).toBeLessThanOrEqual(7 * DAY);

    // the files start folded
    const fold = screen.getByRole("button", { name: /Biggest new files/ });
    expect(fold).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryAllByRole("checkbox", { name: /^Pick / })).toHaveLength(0);
    fireEvent.click(fold);

    const review = screen.getByRole("button", { name: "Review files" });
    expect(review).toBeDisabled();
    const picks = screen.getAllByRole("checkbox", { name: /^Pick / });
    expect(picks.length).toBeGreaterThan(2);
    fireEvent.click(picks[0]!);
    fireEvent.click(picks[1]!);
    const go = screen.getByRole("button", { name: /^Review 2 files \(/ });
    expect(go).toBeEnabled();
    noBadText();

    fireEvent.click(go);
    await waitFor(() => expect(prepared).toHaveLength(1));
    const d = days[days.length - 1]!;
    expect(prepared[0]).toEqual({ kind: "picked", ids: [d.files[0]!.id, d.files[1]!.id] });
    noBadText();
  });

  it("clears the selection when the same bar is clicked again", async () => {
    sessionStorage.clear();
    render(<App api={createMockApi()} />);
    const all = await bars();
    fireEvent.click(all[0]!);
    expect(await screen.findByText("Biggest new files")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { pressed: true, name: /added, .* removed/ }));
    await waitFor(() => expect(screen.queryByText("Biggest new files")).not.toBeInTheDocument());
  });

  it("shows a window of bars on a long range and moves it with Earlier and Later", async () => {
    sessionStorage.clear();
    render(<App api={createMockApi()} />);
    await bars();
    fireEvent.click(screen.getByRole("radio", { name: "All" }));
    const earlier = await screen.findByRole("button", { name: "Earlier" });
    const later = screen.getByRole("button", { name: "Later" });
    expect(later).toBeDisabled(); // it starts at today
    expect((await bars()).length).toBeLessThanOrEqual(27);
    const span = () => document.querySelector(".dd-page-span")!.textContent;
    const before = span();
    fireEvent.click(earlier);
    expect(span()).not.toBe(before);
    expect(later).toBeEnabled();
    fireEvent.click(later);
    expect(span()).toBe(before);
    noBadText();
  });
});
