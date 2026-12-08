import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "../App";
import { createMockApi } from "../api/mock";
import type { SeekApi } from "../api/types";
import { pickHeadline, type HeadlineInput } from "../lib/headlines";
import { flows, series } from "../lib/history";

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
      historyPast: async () => [],
    };
    render(<App api={api} />);
    await waitFor(() => expect(document.querySelectorAll(".ov-tab").length).toBeGreaterThan(0));
    expect(document.body.textContent).not.toMatch(/NaN|undefined|Infinity/);
    expect(screen.getByText("Nothing moved much.")).toBeInTheDocument();
  });
});
