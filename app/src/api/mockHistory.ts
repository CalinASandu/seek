// Mock storage history for the browser preview: three of the mock PC's drives with stories worth telling.
//  - C: installed Seek 75 days ago, grows steadily toward full (Downloads and AppData mostly), one Windows cleanup dip.
//  - D: grew, then a big Decimator cleanup 12 days ago.
//  - Backup: plugged in now and then, each backup a jump.
import type { DriveHistory, FillSample, FolderSnapshot, GoneFile, PastMonth } from "./types";

const GB = 1024 ** 3;
const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** Same numbers on every load (a tiny LCG), so screenshots and tests are stable. */
function rng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

function monthStart(ms: number): number {
  const d = new Date(ms);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1);
}

interface Story {
  total: number;
  /** Used bytes now. */
  end: number;
  installedDaysAgo: number;
  /** Sampled only on these days ago (a drive that is plugged in now and then); all days when absent. */
  seenOn?: number[];
  /** Used bytes `daysAgo` before now, before noise. */
  curve: (daysAgo: number) => number;
  folders: { path: string; share: number; trend: (daysAgo: number) => number }[];
  pastMonths: number;
  gone: GoneFile[];
}

function build(story: Story, now: number, seed: number): { history: DriveHistory; past: PastMonth[] } {
  const r = rng(seed);
  const fill: FillSample[] = [];
  const folders: FolderSnapshot[] = [];
  const days = story.seenOn ?? Array.from({ length: story.installedDaysAgo + 1 }, (_, i) => story.installedDaysAgo - i);
  for (const daysAgo of days) {
    const perDay = story.seenOn ? 1 : 4;
    for (let k = 0; k < perDay; k++) {
      const t = now - daysAgo * DAY + k * 6 * HOUR - (perDay - 1) * 6 * HOUR;
      if (t > now) continue;
      const noise = (r() - 0.5) * 0.4 * GB;
      const used = Math.min(story.total, Math.max(0, story.curve(daysAgo - k / perDay) + noise));
      fill.push({ timeMs: t, used, total: story.total });
    }
    const base = story.curve(daysAgo);
    const day = Date.UTC(new Date(now - daysAgo * DAY).getUTCFullYear(), new Date(now - daysAgo * DAY).getUTCMonth(), new Date(now - daysAgo * DAY).getUTCDate());
    let rest = base;
    const row: [string, number][] = story.folders.map((f) => {
      const v = Math.max(0, base * f.share + f.trend(daysAgo));
      rest -= v;
      return [f.path, v];
    });
    row.push(["", Math.max(0, rest)]);
    folders.push({ dayMs: day, folders: row });
  }
  fill.sort((a, b) => a.timeMs - b.timeMs);
  // the last sample is exactly today's used space
  if (fill.length) fill[fill.length - 1] = { timeMs: now, used: story.end, total: story.total };

  // The past: how today's files arrived. Older months carry less, the last year the most.
  const past: PastMonth[] = [];
  const first = story.curve(story.installedDaysAgo);
  const weights = Array.from({ length: story.pastMonths }, (_, i) => 0.4 + (i / story.pastMonths) * 1.2 + r() * 0.5);
  const wsum = weights.reduce((a, b) => a + b, 0);
  // Indexed files cover about 88 % of used space (the rest is system files, the pagefile).
  const indexed = first * 0.88;
  for (let i = 0; i < story.pastMonths; i++) {
    const m = monthStart(now - story.installedDaysAgo * DAY - (story.pastMonths - 1 - i) * 30.5 * DAY);
    const bytes = (indexed * (weights[i] ?? 0)) / wsum;
    past.push({ monthMs: m, folders: story.folders.map((f) => [f.path, bytes * f.share] as [string, number]).concat([["", bytes * (1 - story.folders.reduce((a, f) => a + f.share, 0))]]) });
  }
  return { history: { version: 1, fill, folders, gone: story.gone }, past };
}

export function createMockHistory(now = Date.now()) {
  const stories: Record<string, Story> = {
    "dev-c": {
      total: 476 * GB,
      end: 358 * GB,
      installedDaysAgo: 75,
      // +31 GB in the last 30 days; a Windows Update cleanup took 6 GB 40 days ago
      curve: (d) => 358 * GB - d * 1.03 * GB - (d > 40 ? -6 * GB : 0) - Math.max(0, d - 60) * 0.2 * GB,
      folders: [
        { path: "C:\\Users\\Calin\\Downloads", share: 0.12, trend: (d) => -d * 0.42 * GB },
        { path: "C:\\Users\\Calin\\AppData\\Local", share: 0.16, trend: (d) => -d * 0.28 * GB },
        { path: "C:\\Users\\Calin\\Videos", share: 0.09, trend: (d) => -d * 0.12 * GB },
        { path: "C:\\Program Files", share: 0.14, trend: (d) => -d * 0.08 * GB },
        { path: "C:\\Windows", share: 0.17, trend: (d) => (d > 40 ? 6 * GB : 0) },
        { path: "C:\\Users\\Calin\\Documents", share: 0.05, trend: () => 0 },
      ],
      pastMonths: 26,
      gone: [{ path: "C:\\Windows\\SoftwareDistribution\\Download\\windows11.0-kb5044284.msu", size: 3.9 * GB, seenMs: now - 40 * DAY }],
    },
    "dev-d": {
      total: 1863 * GB,
      end: 1451 * GB,
      installedDaysAgo: 75,
      // grew ~2 GB/day, then 128 GB of duplicates went 12 days ago
      curve: (d) => 1451 * GB - d * 1.1 * GB + (d > 12 ? 128 * GB : 0) - Math.max(0, d - 30) * 0.9 * GB,
      folders: [
        { path: "D:\\Games\\SteamLibrary", share: 0.31, trend: (d) => -d * 0.6 * GB },
        { path: "D:\\Photos", share: 0.18, trend: (d) => (d > 12 ? 74 * GB : 0) },
        { path: "D:\\Projects", share: 0.08, trend: (d) => -d * 0.25 * GB },
        { path: "D:\\Movies", share: 0.22, trend: (d) => (d > 12 ? 54 * GB : 0) },
      ],
      pastMonths: 48,
      gone: [
        { path: "D:\\Movies\\Copies\\Interstellar (2014) 2160p.mkv", size: 54.2 * GB, seenMs: now - 12 * DAY },
        { path: "D:\\Photos\\Import 2019 (copy)\\DCIM.zip", size: 41.7 * GB, seenMs: now - 12 * DAY },
        { path: "D:\\Photos\\Old phone backup.zip", size: 32.3 * GB, seenMs: now - 12 * DAY },
        { path: "D:\\Games\\SteamLibrary\\steamapps\\downloading\\1091500\\depot.bin", size: 8.1 * GB, seenMs: now - 27 * DAY },
        { path: "D:\\Projects\\seek\\target\\release\\deps.tar", size: 1.2 * GB, seenMs: now - 33 * DAY },
      ],
    },
    "dev-backup": {
      total: 1863 * GB,
      end: 1562 * GB,
      installedDaysAgo: 75,
      seenOn: [75, 61, 47, 33, 19, 3],
      curve: (d) => 1562 * GB - (d >= 19 ? 82 * GB : 0) - (d >= 33 ? 77 * GB : 0) - (d >= 47 ? 90 * GB : 0) - (d >= 61 ? 69 * GB : 0),
      folders: [{ path: "E:\\Backups", share: 0.86, trend: () => 0 }],
      pastMonths: 30,
      gone: [],
    },
  };
  const built = Object.fromEntries(Object.entries(stories).map(([id, s], i) => [id, build(s, now, 7 + i * 101)]));
  const empty: DriveHistory = { version: 1, fill: [], folders: [], gone: [] };
  return {
    get(deviceId: string, fromMs: number): DriveHistory {
      const h = built[deviceId]?.history;
      if (!h) return empty;
      return { ...h, fill: h.fill.filter((s) => s.timeMs >= fromMs), folders: h.folders.filter((f) => f.dayMs >= fromMs) };
    },
    past(deviceId: string): PastMonth[] {
      return built[deviceId]?.past ?? [];
    },
  };
}
