// Odd inputs: places where data used to vanish, repeat or show the wrong thing. Each test names the input.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { formatCount, formatModified, formatRelative, formatSize } from "../lib/format";
import { DAY, bucketStart, flows, type Point } from "../lib/history";
import { segmentName } from "../lib/query";
import { splitTail } from "../lib/clean";
import { flowAt, timeTicks } from "../components/overview/TimeChart";

describe("formatSize / formatCount at a unit boundary", () => {
  it("rolls a value that rounds to 1024 into the next unit", () => {
    expect(formatSize(1024 * 1024 - 1)).toBe("1 MB");
    expect(formatSize(1023.6 * 1024)).toBe("1 MB");
    expect(formatSize(1024 ** 3 - 1)).toBe("1 GB");
    expect(formatSize(1023.4 * 1024)).toBe("1023 KB");
    expect(formatSize(1024)).toBe("1 KB");
  });
  it("never shows 1000k", () => {
    expect(formatCount(999_499)).toBe("999k");
    expect(formatCount(999_500)).toBe("1M");
    expect(formatCount(999_999)).toBe("1M");
  });
});

describe("dates that mean nothing", () => {
  it("shows no date for a modified time of 0 or NaN, not 1 Jan 1970 or 'Invalid Date'", () => {
    expect(formatModified(0)).toBe("—");
    expect(formatModified(Number.NaN)).toBe("—");
    expect(formatRelative(Number.NaN)).toBe("—");
  });
});

describe("highlighting names whose lower case is longer", () => {
  it("marks the matched letters of 'İstanbul', not the ones next to them", () => {
    const hit = segmentName("İstanbul.txt", ["stan"]).filter((s) => s.hit).map((s) => s.text);
    expect(hit).toEqual(["stan"]);
  });
});

// the tsconfig has no Node types: the zone is set through the process env the runner has
const env = (globalThis as unknown as { process: { env: Record<string, string | undefined> } }).process.env;

describe("days that are 23 or 25 hours long", () => {
  const zone = env.TZ;
  beforeAll(() => {
    env.TZ = "America/New_York";
  });
  afterAll(() => {
    if (zone === undefined) delete env.TZ;
    else env.TZ = zone;
  });
  const local = (y: number, m: number, d: number, h = 0) => new Date(y, m, d, h).getTime();
  const step = (t: number, used: number): Point => ({ t, used, total: 1000, rebuilt: true });

  it("the test zone really has a 25 hour day", () => {
    expect(local(2026, 10, 2) - local(2026, 10, 1)).toBe(25 * 3600_000);
  });

  it("spreads a rebuilt step over every day, none twice and none skipped (clocks go back on 1 Nov)", () => {
    const pts = [step(local(2026, 9, 30), 0), step(local(2026, 10, 4), 400)];
    const days = flows(pts, 0, "day");
    expect(days.map((f) => f.start)).toEqual([30, 31, 32, 33, 34].map((n) => local(2026, 9, n)));
    expect(days.reduce((s, f) => s + f.added, 0)).toBeCloseTo(400);
    // the 25 hour day carries 25 hours' share
    expect(days[2]!.added / days[1]!.added).toBeCloseTo(25 / 24);
  });

  it("spreads a rebuilt step over every week, each in its own Monday bucket", () => {
    const oct26 = local(2026, 9, 26); // a Monday
    const pts = [step(oct26, 0), step(local(2026, 10, 30), 350)];
    const weeks = flows(pts, 0, "week");
    expect(weeks.map((f) => f.start)).toEqual([0, 7, 14, 21, 28].map((n) => local(2026, 9, 26 + n)));
    expect(weeks.reduce((s, f) => s + f.added, 0)).toBeCloseTo(350);
    expect(weeks[0]!.added).toBeCloseTo(70, 0);
  });

  it("starts a week at midnight on a Monday, also when the week had a clock change", () => {
    const sun = local(2026, 10, 1, 12); // the 25 hour Sunday
    expect(bucketStart(sun, "week")).toBe(local(2026, 9, 26));
    expect(new Date(bucketStart(local(2026, 10, 4, 9), "week")).getHours()).toBe(0);
  });

  it("puts every time tick of a short view at midnight, labelled with its own day", () => {
    const ticks = timeTicks(local(2026, 2, 1), local(2026, 2, 15, 12));
        for (const t of ticks) expect(new Date(t.t).getHours()).toBe(0);
    expect(ticks.map((t) => new Date(t.t).getDate())).toEqual([1, 8, 15]);
  });
});

describe("hovering the in/out bars", () => {
  const WEEK = 7 * DAY;
  const f = (start: number) => ({ start, added: 1, removed: 0, rebuilt: false });
  it("finds the bar the time falls in", () => {
    const list = [f(0), f(WEEK)];
    expect(flowAt(list, 3 * DAY, WEEK)?.start).toBe(0);
    expect(flowAt(list, WEEK + 1, WEEK)?.start).toBe(WEEK);
  });
  it("shows nothing over a gap, not the last bar before it", () => {
    expect(flowAt([f(0), f(10 * WEEK)], 5 * WEEK, WEEK)).toBeNull();
    expect(flowAt([f(0)], 40 * WEEK, WEEK)).toBeNull();
  });
});

describe("cutting a path that holds emoji", () => {
  it("never cuts an emoji in two (that shows as two broken characters)", () => {
    const folder = "C:\\Users\\me\\Photos";
    for (let pad = 0; pad < 4; pad++) {
      const name = "😀".repeat(30) + ".jpg" + "x".repeat(pad);
      const { head, tail } = splitTail(`${folder}\\${name}`, 36);
      expect(head + tail).toBe(`${folder}\\${name}`);
      expect(head).not.toMatch(/[\ud800-\udbff]$/);
      expect(tail).not.toMatch(/^[\udc00-\udfff]/);
    }
  });
});
