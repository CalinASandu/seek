import type { DupCopy, DupGroup, HistoryEntry, LeftoverRow, Level, Lock, Suggestions } from "../api/types";

/** The level, always written out; colour and the bars only repeat it. */
export const LEVEL_TEXT: Record<Level, string> = {
  veryLikely: "Very likely left over",
  likely: "Likely left over",
  notSure: "Not sure",
  probablyInUse: "Probably still in use",
};

/** The same levels for a suggestion: how likely nothing needs it. */
export const UNNEEDED_TEXT: Record<Level, string> = {
  veryLikely: "Very likely not needed",
  likely: "Likely not needed",
  notSure: "Not sure",
  probablyInUse: "Probably still used",
};

/**
 * The leftovers worth counting: everything but the folders of apps probably still in use. The Leftovers tab's total
 * and the Overview's card both count these, so they always agree.
 */
export function likelyLeftovers(rows: LeftoverRow[]): LeftoverRow[] {
  return rows.filter((r) => r.level !== "probablyInUse");
}

/** Bars filled out of four. */
export const LEVEL_BARS: Record<Level, number> = { veryLikely: 4, likely: 3, notSure: 2, probablyInUse: 1 };

/**
 * Why a row can't be ticked, in plain words. Mirrors `reasons.rs::lock_reason` (which is phrased for
 * after the fact, "...so it was left in place"); here it is said about a row that is still there.
 */
export function lockText(lock: Lock): string {
  switch (lock) {
    case "systemFolder": return "Part of Windows or your user folders, so it stays.";
    case "programFiles": return "In Program Files, so it stays.";
    case "otherUser": return "Belongs to another user, so it stays.";
    case "appData": return "In an app data folder, so it stays.";
    case "toolFolder": return "Inside a tool folder (.git, node_modules and the like), so it stays.";
    case "noRecycleBin": return "This drive has no Recycle Bin, so Windows might delete it for good. It stays.";
    case "binFull": return "The Recycle Bin on this drive is too full to hold it. Empty it first.";
    case "pathTooLong": return "Some paths in it are too long for the Recycle Bin, so it stays.";
    case "cloudPlaceholder": return "An online-only cloud file, so it stays.";
    case "protected": return "You marked it as always protected, so it stays.";
    case "linkedPc": return "On a linked PC. Seek only removes files on this PC.";
    case "unsupportedPath": return "Seek can't remove this kind of path, so it stays.";
    case "reparsePoint": return "A link to somewhere else, so it stays.";
    case "claimed": return "An app or a running program is using it, so it stays.";
    case "sharedFolder": return "Inside a folder Windows and other apps share, so it stays.";
    case "unreadable": return "Seek can't read everything inside, so it won't remove it.";
  }
}

/** One spelling for comparing paths from the UI and from the engine: lower case, backslashes, no trailing separator. */
export const normPath = (p: string): string => p.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
const norm = normPath;

/** Is `path` one of the protected entries, or inside one? Case-insensitive, like Windows. */
export function isProtectedPath(path: string, list: readonly string[]): boolean {
  if (list.length === 0) return false;
  const p = norm(path);
  return list.some((entry) => {
    const e = norm(entry);
    return e !== "" && (p === e || p.startsWith(`${e}\\`));
  });
}

export function fileName(path: string): string {
  const i = path.lastIndexOf("\\");
  return i < 0 ? path : path.slice(i + 1);
}

export function folderOf(path: string): string {
  const i = path.lastIndexOf("\\");
  return i <= 0 ? path : path.slice(0, i);
}

/** `i`, moved back one if it sits between the two halves of an emoji (or any other character outside the basic plane). */
export function cutAt(s: string, i: number): number {
  const c = s.charCodeAt(i);
  return c >= 0xdc00 && c <= 0xdfff && i > 0 ? i - 1 : i;
}

/** Splits a path so the end (the name) stays visible when the start is cut: `head` shrinks, `tail` doesn't. */
export function splitTail(path: string, keep = 36): { head: string; tail: string } {
  const i = path.lastIndexOf("\\");
  if (i < 0) return { head: "", tail: path };
  // the separator goes with the name, so a cut path reads like C:\Users\Ca…\name
  const cut = path.length - i - 1 > keep ? cutAt(path, path.length - keep) : i;
  return { head: path.slice(0, cut), tail: path.slice(cut) };
}

/** Space that can really be freed from one group: removable copies, leaving one copy if none is locked. */
export function freeableOf(size: number, locked: boolean[]): number {
  const removable = locked.filter((l) => !l).length;
  const anyLocked = removable < locked.length;
  return size * Math.max(0, anyLocked ? removable : removable - 1);
}

/** A group's copies as the UI sees them: protected paths count as locked. */
export function lockOf(copy: DupCopy, protectedPaths: readonly string[]): Lock | null {
  return copy.lock ?? (isProtectedPath(copy.path, protectedPaths) ? "protected" : null);
}

export function groupFreeable(group: DupGroup, protectedPaths: readonly string[]): number {
  return freeableOf(group.size, group.copies.map((c) => lockOf(c, protectedPaths) !== null));
}

/** What kind of removal it was, for the history list. */
export const WHY_VERB: Record<string, string> = {
  duplicate: "Duplicate",
  leftover: "Leftover",
  uninstall: "Left after uninstall",
  staleData: "Seek's old data",
  picked: "Picked in Overview",
  clutter: "Builds up by itself",
  forgotten: "You may have forgotten",
};

/** What auto-clean removed since `fromMs` (counted when it was moved), and how much of it is still in the
 *  Recycle Bin. Mirrors `autoclean::cleaned_since`. */
export function autoCleaned(entries: HistoryEntry[], fromMs: number): { cleaned: number; inBin: number } {
  let cleaned = 0;
  let inBin = 0;
  for (const e of entries) {
    if (!e.run || e.timeMs < fromMs || !e.binPath || e.putBackMs) continue;
    cleaned += e.size;
    if (!e.deleted) inBin += e.size;
  }
  return { cleaned, inBin };
}

/** What Seek suggests freeing, in bytes: the one total the Suggestions tab and the Overview card share. Rows
 *  probably still in use are not counted. */
export function suggestionsTotal(s: Suggestions): number {
  return freeableSize([...s.creep, ...s.detected, ...s.forgotten, ...s.games]);
}

/** What rows add up to in every suggestion total: rows probably still in use don't count. */
export function freeableSize(rows: { size: number; level?: Level }[]): number {
  return rows.reduce((a, r) => (r.level === "probablyInUse" ? a : a + r.size), 0);
}

/** The groups a tab shows: at least one copy can really be removed, and (if a drive is picked) one copy is on it. */
export function visibleGroups(groups: DupGroup[], deviceId: string | null, protectedPaths: readonly string[]): DupGroup[] {
  return groups.filter(
    (g) => groupFreeable(g, protectedPaths) > 0 && (deviceId === null || g.copies.some((c) => c.deviceId === deviceId)),
  );
}
