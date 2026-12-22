//! Storage history: what the Overview needs to tell how a drive filled up. OS-free; the service samples and stores.
//! Timestamps are unix epoch milliseconds. Folder paths are mount-relative (`\Users\me`); "" = everything else.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::index::DeviceIndex;
use crate::space::FolderTotals;

pub const GONE_MIN_BYTES: u64 = 100 * 1024 * 1024;
pub const GONE_KEEP: usize = 200;
pub const FILL_EVERY_MS: i64 = 6 * 60 * 60 * 1000;
pub const DENSE_DAYS: i64 = 90;
pub const HISTORY_VERSION: u32 = 1;

const DAY_MS: i64 = 86_400_000;
const WEEK_DAYS: i64 = 7;
const MAX_DEPTH: usize = 3;
const MAX_TRACKED: usize = 40;
const MIN_FOLDER_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CHAIN: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FillSample {
    pub time_ms: i64,
    pub used: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FolderSnapshot {
    pub day_ms: i64,
    pub folders: Vec<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GoneFile {
    pub path: String,
    pub size: u64,
    pub seen_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveHistory {
    pub version: u32,
    pub fill: Vec<FillSample>,
    pub folders: Vec<FolderSnapshot>,
    pub gone: Vec<GoneFile>,
}

impl Default for DriveHistory {
    fn default() -> Self {
        DriveHistory { version: HISTORY_VERSION, fill: Vec::new(), folders: Vec::new(), gone: Vec::new() }
    }
}

/// Bytes that arrived in one calendar month (UTC), per folder, and per day (UTC day start, bytes), so a day or week
/// of the past is drawn as it was, not as an even share of its month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PastMonth {
    pub month_ms: i64,
    pub folders: Vec<(String, u64)>,
    #[serde(default)]
    pub days: Vec<(i64, u64)>,
}

fn day_of(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

/// Levels of `row` below the drive root (1 = directly in it); counting stops once past `MAX_DEPTH`.
fn depth_of(ix: &DeviceIndex, row: u32) -> usize {
    let mut depth = 1;
    let mut cur = ix.parent(row);
    while let Some(p) = cur {
        depth += 1;
        if depth > MAX_DEPTH {
            break;
        }
        cur = ix.parent(p);
    }
    depth
}

/// The folders worth following (down to depth 3, each at least max(1 GiB, 0.5 % of the drive), the 40 largest) with
/// the bytes held by each one itself (without its tracked sub-folders), plus "" for the rest of the drive.
pub fn tracked_folders(ix: &DeviceIndex, t: &FolderTotals, drive_total: u64) -> Vec<(String, u64)> {
    let min = MIN_FOLDER_BYTES.max(drive_total / 200);
    let mut picked: Vec<(u64, u32)> = (0..ix.len() as u32)
        .filter(|&r| ix.is_alive(r) && ix.is_dir(r) && t.bytes(Some(r)) >= min && depth_of(ix, r) <= MAX_DEPTH)
        .map(|r| (t.bytes(Some(r)), r))
        .collect();
    picked.sort_unstable_by_key(|&(b, r)| (Reverse(b), r));
    picked.truncate(MAX_TRACKED);

    let slot: HashMap<u32, usize> = picked.iter().enumerate().map(|(i, &(_, r))| (r, i)).collect();
    let mut own: Vec<u64> = picked.iter().map(|&(b, _)| b).collect();
    let mut tracked_top = 0u64;
    for &(bytes, r) in &picked {
        // The nearest tracked ancestor gives these bytes up; a folder with none is a top-level one.
        let mut cur = ix.parent(r);
        let mut parent = None;
        while let Some(p) = cur {
            if let Some(&i) = slot.get(&p) {
                parent = Some(i);
                break;
            }
            cur = ix.parent(p);
        }
        match parent {
            Some(i) => own[i] = own[i].saturating_sub(bytes),
            None => tracked_top += bytes,
        }
    }
    let mut out: Vec<(String, u64)> =
        picked.iter().zip(own).map(|(&(_, r), b)| (ix.full_path(r, ""), b)).collect();
    out.push((String::new(), t.bytes(None).saturating_sub(tracked_top)));
    out
}

/// Start of the UTC calendar month holding `ms`.
fn month_start(ms: i64) -> i64 {
    // Days -> civil date and back (Howard Hinnant's algorithms); months run March..February internally.
    let z = day_of(ms) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    // First of the month: day-of-month 1 means `doy` = (153 * mp + 2) / 5 within the same March-based year.
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5;
    (era * 146_097 + doe - 719_468) * DAY_MS
}

/// Arrival dates before this (1 Jan 1990) are not real: unset times read as 1970 or 1980 (zip tools, cameras, other
/// file systems), and no file on a drive in use arrived then.
pub const EARLIEST_TRUSTED_MS: i64 = 631_152_000_000;

/// How today's files arrived, and how much of them has an arrival date that can't be right (none, before
/// [`EARLIEST_TRUSTED_MS`], or more than a day in the future). Those are left out of the months, not guessed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Past {
    pub months: Vec<PastMonth>,
    pub undated_bytes: u64,
    pub undated_files: u64,
}

/// A stretch this long with next to nothing arriving ends a drive's past: what came before it is part of its start.
const QUIET_GAP_MS: i64 = 183 * DAY_MS;

/// Where a drive's past really begins: the first month after its last long quiet stretch. A few old files (photos
/// from 2004, system files dated by an install image) would otherwise stretch every chart over years of nothing.
/// A month is quiet below a tenth of the average month; the gap is measured between busy months, so a drive that
/// has been still since (a backup disk) keeps its history.
fn active_from(months: &[PastMonth]) -> usize {
    let bytes = |m: &PastMonth| m.folders.iter().map(|(_, b)| b).sum::<u64>();
    let Some(last) = months.len().checked_sub(1) else { return 0 };
    let quiet = months.iter().map(bytes).sum::<u64>() / months.len() as u64 / 10;
    let (mut start, mut busy) = (last, None::<i64>);
    for (i, m) in months.iter().enumerate().rev() {
        if bytes(m) < quiet {
            continue;
        }
        if busy.is_some_and(|t| t - m.month_ms > QUIET_GAP_MS) {
            break;
        }
        (start, busy) = (i, Some(m.month_ms));
    }
    start
}

/// Month by month, how many bytes of the live files arrived, per deepest tracked folder holding them (else "").
/// A file counts when it arrived on this drive (see `arrival`): a copy or a download is created then, whatever its
/// modified time says, and the folders inside a row of Where it went are counted the same way. It starts after the
/// drive's last long quiet stretch (see `active_from`): the files before are on the drive, not drawn as months.
pub fn past(ix: &DeviceIndex, folders: &[String], now_ms: i64) -> Past {
    let wanted: Vec<&str> = folders.iter().filter(|f| !f.is_empty()).map(String::as_str).collect();
    let rows = ix.find_folders("", &wanted);
    let slot: HashMap<u32, &str> = rows.iter().zip(&wanted).filter_map(|(r, &p)| r.map(|r| (r, p))).collect();
    let mut months: BTreeMap<i64, HashMap<&str, u64>> = BTreeMap::new();
    let mut days: BTreeMap<i64, u64> = BTreeMap::new();
    let (mut undated_bytes, mut undated_files) = (0u64, 0u64);
    for r in 0..ix.len() as u32 {
        if !ix.is_alive(r) || ix.is_dir(r) || ix.size(r) == 0 {
            continue;
        }
        let when = arrival(ix, r);
        if !(EARLIEST_TRUSTED_MS..=now_ms.saturating_add(DAY_MS)).contains(&when) {
            undated_bytes += ix.size(r);
            undated_files += 1;
            continue;
        }
        let mut folder = "";
        let mut cur = ix.parent(r);
        for _ in 0..MAX_CHAIN {
            let Some(p) = cur else { break };
            if let Some(&path) = slot.get(&p) {
                folder = path;
                break;
            }
            cur = ix.parent(p);
        }
        *months.entry(month_start(when)).or_default().entry(folder).or_default() += ix.size(r);
        *days.entry(day_of(when) * DAY_MS).or_default() += ix.size(r);
    }
    let mut months: Vec<PastMonth> = months
        .into_iter()
        .map(|(month_ms, by)| {
            let mut folders: Vec<(String, u64)> = by.into_iter().map(|(f, b)| (f.to_string(), b)).collect();
            folders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let days =
                days.range(month_ms..).take_while(|(d, _)| month_start(**d) == month_ms).map(|(d, b)| (*d, *b)).collect();
            PastMonth { month_ms, folders, days }
        })
        .collect();
    months.drain(..active_from(&months));
    Past { months, undated_bytes, undated_files }
}

/// When a file arrived: created if known, else last modified.
fn arrival(ix: &DeviceIndex, r: u32) -> i64 {
    if ix.created(r) > 0 {
        ix.created(r)
    } else {
        ix.modified(r)
    }
}

/// The rows of files that arrived in `[from_ms, to_ms)`, largest first (ties by row), at most `limit`.
pub fn arrived(ix: &DeviceIndex, from_ms: i64, to_ms: i64, limit: usize) -> Vec<u32> {
    let mut rows: Vec<u32> = (0..ix.len() as u32)
        .filter(|&r| ix.is_alive(r) && !ix.is_dir(r) && ix.size(r) > 0 && (from_ms..to_ms).contains(&arrival(ix, r)))
        .collect();
    rows.sort_unstable_by_key(|&r| (Reverse(ix.size(r)), r));
    rows.truncate(limit);
    rows
}

/// Where the files that arrived since `from_ms` landed inside `root` (None = the whole drive): the deepest folders
/// that hold them. From each sub-folder of `root` holding at least 5 % of the new bytes, the walk goes down while one
/// child holds at least 70 % of a folder's new bytes, and stops at the folder whose new bytes are split. The folders
/// returned never contain one another; the largest `limit`, as (row, new bytes). A file arrives when it was created
/// on this drive (a copy or a download is new), else when it was last modified. Only files that arrived in
/// `[from_ms, to_ms)` count.
pub fn landed(ix: &DeviceIndex, root: Option<u32>, from_ms: i64, to_ms: i64, limit: usize) -> Vec<(u32, u64)> {
    let mut under: HashMap<u32, u64> = HashMap::new();
    let mut total = 0u64;
    let mut chain = Vec::new();
    for r in 0..ix.len() as u32 {
        if !ix.is_alive(r) || ix.is_dir(r) || ix.size(r) == 0 {
            continue;
        }
        let when = arrival(ix, r);
        if when < from_ms || when >= to_ms {
            continue;
        }
        chain.clear();
        let mut cur = ix.parent(r);
        let mut in_root = root.is_none();
        for _ in 0..MAX_CHAIN {
            let Some(p) = cur else { break };
            if Some(p) == root {
                in_root = true;
                break;
            }
            chain.push(p);
            cur = ix.parent(p);
        }
        if !in_root {
            continue;
        }
        total += ix.size(r);
        for &p in &chain {
            *under.entry(p).or_default() += ix.size(r);
        }
    }
    let mut kids: HashMap<Option<u32>, Vec<(u64, u32)>> = HashMap::new();
    for (&d, &b) in &under {
        kids.entry(ix.parent(d)).or_default().push((b, d));
    }
    kids.values_mut().for_each(|k| k.sort_unstable_by_key(|&(b, d)| (Reverse(b), d)));
    let deepest = |mut d: u32| {
        while let Some(&(b, kid)) = kids.get(&Some(d)).and_then(|k| k.first()) {
            if u128::from(b) * 10 < u128::from(under[&d]) * 7 {
                break;
            }
            d = kid;
        }
        (d, under[&d])
    };
    let mut out: Vec<(u32, u64)> = kids
        .get(&root)
        .into_iter()
        .flatten()
        .filter(|&&(b, _)| b > 0 && u128::from(b) * 20 >= u128::from(total))
        .map(|&(_, d)| deepest(d))
        .collect();
    out.sort_unstable_by_key(|&(d, b)| (Reverse(b), d));
    out.truncate(limit);
    out
}

impl DriveHistory {
    /// Adds a fill sample in its place in time, unless it is from the future of `now_ms` or within `FILL_EVERY_MS`
    /// after the sample before it with `used` moved by less than 1 % of the drive. Returns whether kept. A sample
    /// older than the newest one is not refused: after the clock was set ahead once, that would stop the history.
    pub fn add_fill(&mut self, s: FillSample, now_ms: i64) -> bool {
        if s.time_ms > now_ms {
            return false;
        }
        let at = self.fill.partition_point(|x| x.time_ms <= s.time_ms);
        if let Some(last) = at.checked_sub(1).map(|i| &self.fill[i]) {
            let moved = last.used.abs_diff(s.used);
            let big = moved > 0 && u128::from(moved) * 100 >= u128::from(s.total.max(last.total));
            if s.time_ms - last.time_ms < FILL_EVERY_MS && !big {
                return false;
            }
        }
        self.fill.insert(at, s);
        true
    }

    /// One snapshot per UTC day, in day order: a second one the same day replaces the first.
    pub fn add_folders(&mut self, s: FolderSnapshot) -> bool {
        let day = day_of(s.day_ms);
        let at = self.folders.partition_point(|x| day_of(x.day_ms) < day);
        match self.folders.get_mut(at) {
            Some(same) if day_of(same.day_ms) == day => {
                *same = s;
                true
            }
            _ => {
                self.folders.insert(at, s);
                true
            }
        }
    }

    pub fn add_gone(&mut self, g: GoneFile) {
        self.gone.push(g);
    }

    /// Leaves out what is dated after `now_ms`, for showing: it was written while the clock was ahead (or the clock is
    /// behind now). It stays stored and shows again once its time comes, so neither case loses real history.
    pub fn hide_future(&mut self, now_ms: i64) {
        self.fill.retain(|s| s.time_ms <= now_ms);
        self.folders.retain(|s| day_of(s.day_ms) <= day_of(now_ms));
        self.gone.retain(|g| g.seen_ms <= now_ms);
    }

    /// Fill: everything within `DENSE_DAYS`, then the last sample of each day. Folders: daily within `DENSE_DAYS`,
    /// then the last of each week. Gone files: the newest `GONE_KEEP`.
    pub fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms - DENSE_DAYS * DAY_MS;
        thin(&mut self.fill, |s| s.time_ms, cutoff, 1);
        thin(&mut self.folders, |s| s.day_ms, cutoff, WEEK_DAYS);
        // Over the limit, files dated after `now_ms` (written while the clock was ahead) go first, so they cannot
        // push out the real ones.
        self.gone.sort_by_key(|g| (g.seen_ms <= now_ms, g.seen_ms));
        let extra = self.gone.len().saturating_sub(GONE_KEEP);
        self.gone.drain(..extra);
        self.gone.sort_by_key(|g| g.seen_ms);
    }
}

/// Keeps every item at or after `cutoff`; of the older ones only the last in each `span_days`-day bucket.
fn thin<T>(items: &mut Vec<T>, time: impl Fn(&T) -> i64, cutoff: i64, span_days: i64) {
    let bucket = |t: i64| day_of(t).div_euclid(span_days);
    let mut keep = vec![true; items.len()];
    for i in 0..items.len().saturating_sub(1) {
        let t = time(&items[i]);
        if t < cutoff && time(&items[i + 1]) < cutoff && bucket(t) == bucket(time(&items[i + 1])) {
            keep[i] = false;
        }
    }
    let mut k = keep.into_iter();
    items.retain(|_| k.next().unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RawEntry, ATTR_DIRECTORY};

    const GIB: u64 = 1024 * 1024 * 1024;
    const H: i64 = 3_600_000;

    fn dir(id: u64, parent: u64, name: &str) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size: 0, modified: 5, created: 5, attrs: ATTR_DIRECTORY }
    }

    fn file(id: u64, parent: u64, name: &str, size: u64, created: i64, modified: i64) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size, modified, created, attrs: 0 }
    }

    fn fill(time_ms: i64, used: u64) -> FillSample {
        FillSample { time_ms, used, total: 1000 }
    }

    #[test]
    fn month_starts_are_utc_calendar_months() {
        assert_eq!(month_start(0), 0);
        assert_eq!(month_start(1_700_000_000_000), 1_698_796_800_000); // 14 Nov 2023 -> 1 Nov 2023
        assert_eq!(month_start(1_709_251_199_999), 1_706_745_600_000); // 29 Feb 2024 23:59:59 -> 1 Feb 2024
        assert_eq!(month_start(1_709_251_200_000), 1_709_251_200_000); // 1 Mar 2024 stays
        assert_eq!(month_start(1_704_067_199_000), 1_701_388_800_000); // 31 Dec 2023 -> 1 Dec 2023
    }

    #[test]
    fn fill_keeps_time_order_and_drops_the_too_soon() {
        let mut h = DriveHistory::default();
        assert!(h.add_fill(fill(10 * H, 500), 100 * H));
        assert!(h.add_fill(fill(2 * H, 600), 100 * H), "earlier than the last goes in its place");
        assert!(!h.add_fill(fill(12 * H, 505), 100 * H), "within 6 h and used moved 0.5 %");
        assert!(h.add_fill(fill(12 * H, 510), 100 * H), "within 6 h but used moved 1 %");
        assert!(!h.add_fill(fill(17 * H, 510), 100 * H), "5 h after the last");
        assert!(h.add_fill(fill(18 * H, 510), 100 * H), "6 h after the last");
        assert!(!h.add_fill(fill(200 * H, 510), 100 * H), "after now: clock jump");
        let times: Vec<i64> = h.fill.iter().map(|s| s.time_ms / H).collect();
        assert_eq!(times, [2, 10, 12, 18]);
    }

    /// The clock was set ahead once, then put right: what comes after still counts, and the stray sample and
    /// snapshot from the future are not shown until their time comes. Nothing is deleted.
    #[test]
    fn a_clock_set_ahead_once_does_not_stop_the_history() {
        let mut h = DriveHistory::default();
        let snap = |day_ms: i64, b: u64| FolderSnapshot { day_ms, folders: vec![("".into(), b)] };
        assert!(h.add_fill(fill(10 * H, 500), 10 * H));
        assert!(h.add_fill(fill(5000 * H, 900), 5000 * H), "written while the clock was ahead");
        h.add_folders(snap(200 * DAY_MS, 9));
        for t in [20, 30, 40] {
            assert!(h.add_fill(fill(t * H, 500 + t as u64), t * H), "the clock is right again at {t} h");
        }
        h.add_folders(snap(DAY_MS, 1));
        h.prune(40 * H);
        let mut shown = h.clone();
        shown.hide_future(40 * H);
        assert_eq!(shown.fill.iter().map(|s| s.time_ms / H).collect::<Vec<_>>(), [10, 20, 30, 40]);
        assert_eq!(shown.folders.iter().map(|s| s.day_ms / DAY_MS).collect::<Vec<_>>(), [1]);
        assert_eq!(h.fill.len(), 5, "the stray sample is kept");
        assert_eq!(h.folders.iter().map(|s| s.day_ms / DAY_MS).collect::<Vec<_>>(), [1, 200]);
    }

    #[test]
    fn one_folder_snapshot_per_utc_day() {
        let mut h = DriveHistory::default();
        let snap = |day_ms: i64, b: u64| FolderSnapshot { day_ms, folders: vec![("".into(), b)] };
        assert!(h.add_folders(snap(DAY_MS * 5, 1)));
        assert!(h.add_folders(snap(DAY_MS * 5 + 3 * H, 2)));
        assert_eq!(h.folders, vec![snap(DAY_MS * 5 + 3 * H, 2)], "same day replaced");
        assert!(h.add_folders(snap(DAY_MS * 6, 3)));
        assert!(h.add_folders(snap(DAY_MS * 5, 4)), "an older day replaces that day, in its place");
        assert_eq!(h.folders, vec![snap(DAY_MS * 5, 4), snap(DAY_MS * 6, 3)]);
        assert!(h.add_folders(snap(DAY_MS * 2, 7)));
        assert_eq!(h.folders.iter().map(|s| s.day_ms / DAY_MS).collect::<Vec<_>>(), [2, 5, 6]);
    }

    #[test]
    fn prune_thins_old_fill_folders_and_gone() {
        let now = 1000 * DAY_MS;
        let mut h = DriveHistory::default();
        // Day 100 (old): three samples; day 950 (recent): three samples.
        for (d, hour) in [(100, 1), (100, 2), (100, 3), (950, 1), (950, 2), (950, 3)] {
            h.fill.push(fill(d * DAY_MS + hour * H, hour as u64));
        }
        // Folder snapshots: days 70..=76 (one old week bucket 10) and 990, 991 (recent).
        for d in [70, 71, 72, 73, 74, 75, 76, 990, 991] {
            h.folders.push(FolderSnapshot { day_ms: d * DAY_MS, folders: vec![] });
        }
        for i in 0..250 {
            h.add_gone(GoneFile { path: format!("f{i}"), size: GONE_MIN_BYTES, seen_ms: i });
        }
        h.prune(now);
        let kept: Vec<u64> = h.fill.iter().map(|s| s.used).collect();
        assert_eq!(kept, [3, 1, 2, 3], "old day keeps its last sample; the recent day keeps all");
        let days: Vec<i64> = h.folders.iter().map(|s| s.day_ms / DAY_MS).collect();
        assert_eq!(days, [76, 990, 991], "days 70..=76 are one week bucket");
        assert_eq!(h.gone.len(), GONE_KEEP);
        assert_eq!(h.gone[0].seen_ms, 50);
        assert_eq!(h.gone.last().unwrap().seen_ms, 249);
    }

    /// C:\ with Users\{alice (2 GiB, Videos 1.5 GiB inside), bob (0.5 GiB)}, Games (3 GiB), pagefile (1 GiB).
    fn drive() -> DeviceIndex {
        let g = |n: f64| (n * GIB as f64) as u64;
        DeviceIndex::from_raw(
            0,
            vec![
                dir(1, 0, "Users"),
                dir(2, 1, "alice"),
                dir(3, 2, "Videos"),
                dir(4, 1, "bob"),
                dir(5, 0, "Games"),
                file(10, 3, "a.mkv", g(1.5), 1_700_000_000_000, 1_700_000_000_000),
                file(11, 2, "b.bin", g(0.5), 1_700_000_000_000, 1_700_000_000_000),
                file(12, 4, "c.bin", g(0.5), 1_700_000_000_000, 1_700_000_000_000),
                file(13, 5, "d.bin", g(3.0), 1_700_000_000_000, 1_700_000_000_000),
                file(14, 0, "pagefile.sys", g(1.0), 1_700_000_000_000, 1_700_000_000_000),
            ],
        )
    }

    #[test]
    fn tracked_folders_follow_the_size_rule() {
        let ix = drive();
        let t = FolderTotals::compute(&ix, None);
        let total = t.bytes(None);
        assert_eq!(total, 6 * GIB + GIB / 2);
        let got = tracked_folders(&ix, &t, total);
        // Users 2.5 GiB incl. bob; alice 2 GiB; Videos 1.5 GiB; Games 3 GiB; bob 0.5 GiB is under 1 GiB.
        let paths: Vec<&str> = got.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["\\Games", "\\Users", "\\Users\\alice", "\\Users\\alice\\Videos", ""]);
        let by: HashMap<&str, u64> = got.iter().map(|(p, b)| (p.as_str(), *b)).collect();
        assert_eq!(by["\\Games"], 3 * GIB);
        assert_eq!(by["\\Users"], GIB / 2, "bob's file stays in Users itself");
        assert_eq!(by["\\Users\\alice"], GIB / 2);
        assert_eq!(by["\\Users\\alice\\Videos"], GIB + GIB / 2);
        assert_eq!(by[""], GIB, "the pagefile");
        assert_eq!(got.iter().map(|(_, b)| b).sum::<u64>(), total, "nothing counted twice or lost");
    }

    #[test]
    fn tracked_folders_ignore_small_deep_and_surplus_folders() {
        let ix = drive();
        let t = FolderTotals::compute(&ix, None);
        // A huge drive: 0.5 % of 1 TiB is 5.12 GiB, nothing qualifies.
        let got = tracked_folders(&ix, &t, 1024 * GIB);
        assert_eq!(got, vec![(String::new(), t.bytes(None))]);

        // Depth 4 is too deep; 50 big folders are cut to the 40 largest.
        let mut e = vec![dir(1, 0, "a"), dir(2, 1, "b"), dir(3, 2, "c"), dir(4, 3, "d"), file(5, 4, "x", 2 * GIB, 1, 1)];
        for i in 0..50u64 {
            e.push(dir(100 + i, 0, &format!("big{i}")));
            e.push(file(200 + i, 100 + i, "f", GIB + i, 1, 1));
        }
        let ix = DeviceIndex::from_raw(0, e);
        let t = FolderTotals::compute(&ix, None);
        let got = tracked_folders(&ix, &t, 1);
        let paths: Vec<&str> = got.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(got.len(), 41);
        assert!(!paths.contains(&"\\a\\b\\c\\d"));
        assert!(paths.contains(&"\\a\\b\\c") && paths.contains(&"\\big49") && !paths.contains(&"\\big0"));
    }

    #[test]
    fn the_past_starts_after_the_last_long_quiet_stretch() {
        const MONTH: i64 = 30 * DAY_MS;
        let at = |i: i64, gb: u64| PastMonth { month_ms: i * MONTH, folders: vec![(String::new(), gb)], days: vec![] };
        // a stray month years before the drive was in use
        assert_eq!(active_from(&[at(0, 5), at(100, 50), at(101, 60), at(103, 40)]), 1);
        // a steady drive with short gaps keeps everything, small months included
        assert_eq!(active_from(&[at(0, 40), at(1, 1), at(4, 50), at(9, 30)]), 0);
        // a drive still since its last busy month keeps its history
        assert_eq!(active_from(&[at(0, 40), at(2, 50)]), 0);
        // quiet months after the start stay: only what is before it goes
        assert_eq!(active_from(&[at(0, 500), at(50, 1), at(51, 1)]), 0);
        assert_eq!(active_from(&[]), 0);
    }

    #[test]
    fn past_sums_per_month_and_deepest_tracked_folder() {
        const NOV_2023: i64 = 1_698_796_800_000;
        const DEC_2023: i64 = 1_701_388_800_000;
        let day = DAY_MS;
        let ix = DeviceIndex::from_raw(
            0,
            vec![
                dir(1, 0, "Users"),
                dir(2, 1, "alice"),
                dir(3, 0, "Games"),
                file(10, 2, "n.bin", 10, NOV_2023 + day, NOV_2023 + day),
                file(11, 2, "copy.bin", 20, DEC_2023 + 3 * day, NOV_2023 + 2 * day), // copied in December: counts then
                file(12, 3, "g.bin", 30, DEC_2023 + day, DEC_2023 + 2 * day),
                file(13, 0, "root.bin", 40, NOV_2023 + 5 * day, NOV_2023 + 5 * day),
                file(14, 2, "nodate.bin", 50, 0, -1),
                file(15, 3, "only_mod.bin", 7, 0, DEC_2023 + day),
                // dates that can't be right: unset (1970), a DOS zero date (1980), the future
                file(16, 3, "epoch.bin", 3, 5_000, 5_000),
                file(17, 3, "dos.bin", 4, 315_532_800_000, 315_532_800_000),
                file(18, 3, "future.bin", 6, DEC_2023 + 400 * day, DEC_2023 + 400 * day),
            ],
        );
        let got = past(&ix, &["\\Users".to_string(), "\\users\\ALICE".to_string(), "\\Games".to_string()], DEC_2023 + 10 * day);
        let f = |a: &str, b: u64| (a.to_string(), b);
        assert_eq!((got.undated_bytes, got.undated_files), (50 + 3 + 4 + 6, 4));
        assert_eq!(
            got.months,
            vec![
                PastMonth {
                    month_ms: NOV_2023,
                    folders: vec![f("", 40), f("\\users\\ALICE", 10)],
                    days: vec![(NOV_2023 + day, 10), (NOV_2023 + 5 * day, 40)],
                },
                PastMonth {
                    month_ms: DEC_2023,
                    folders: vec![f("\\Games", 37), f("\\users\\ALICE", 20)],
                    days: vec![(DEC_2023 + day, 37), (DEC_2023 + 3 * day, 20)],
                },
            ]
        );
    }

    #[test]
    fn landed_goes_down_to_the_folder_that_holds_the_new_files() {
        const NEW: i64 = 2_000;
        let ix = DeviceIndex::from_raw(
            0,
            vec![
                dir(1, 0, "Local"),
                dir(2, 1, "Docker"),
                dir(3, 2, "wsl"),
                dir(4, 3, "data"),
                dir(5, 1, "Temp"),
                dir(6, 1, "Old"),
                dir(7, 0, "Downloads"),
                dir(8, 7, "Sub"),
                file(10, 4, "disk.vhdx", 30 * GIB, NEW, NEW),
                file(11, 3, "small.log", GIB / 100, NEW, NEW),
                file(12, 5, "t.tmp", 2 * GIB, NEW, NEW),
                file(13, 6, "old.bin", 50 * GIB, 1_000, 1_000), // arrived before `from`
                file(14, 5, "speck", GIB / 1000, NEW, NEW),
                file(15, 7, "a.iso", 6 * GIB, NEW, NEW),
                file(16, 8, "b.iso", 4 * GIB, 0, NEW), // no created time: the modified time counts
            ],
        );
        let path = |rows: Vec<(u32, u64)>| rows.into_iter().map(|(r, b)| (ix.full_path(r, ""), b)).collect::<Vec<_>>();
        let local = ix.find_folders("", &["\\Local"])[0];
        assert_eq!(
            path(landed(&ix, local, 1_500, i64::MAX, 10)),
            [("\\Local\\Docker\\wsl\\data".to_string(), 30 * GIB), ("\\Local\\Temp".to_string(), 2 * GIB + GIB / 1000)],
            "down through the folders where one holds 70 %+; Old holds nothing new"
        );
        // Downloads' new bytes are split 6 / 4 between itself and Sub, so it stays Downloads.
        let all = path(landed(&ix, None, 1_500, i64::MAX, 10));
        assert_eq!(all[0].0, "\\Local\\Docker\\wsl\\data");
        assert_eq!(all[1], ("\\Downloads".to_string(), 10 * GIB));
        assert_eq!(all.len(), 2, "Temp is under 5 % of the drive's new bytes");
        assert_eq!(landed(&ix, local, 1_500, i64::MAX, 1).len(), 1);
        assert!(landed(&ix, local, 3_000, i64::MAX, 10).is_empty(), "nothing arrived after 3000");
        assert!(landed(&ix, local, 1_500, 2_000, 10).is_empty(), "the window's end is exclusive");
    }

    #[test]
    fn arrived_lists_the_biggest_files_of_the_window() {
        let ix = DeviceIndex::from_raw(
            0,
            vec![
                dir(1, 0, "D"),
                file(10, 1, "before", 9, 99, 99),
                file(11, 1, "start", 5, 100, 100),
                file(12, 1, "inside", 7, 150, 150),
                file(13, 1, "end", 8, 200, 200),
                file(14, 1, "nocreated", 6, 0, 120),
                file(15, 1, "tie", 7, 160, 160),
                file(16, 1, "empty", 0, 150, 150),
                file(17, 1, "gone", 50, 150, 150),
            ],
        );
        let mut ix = ix;
        ix.apply(&[crate::model::Change::Delete { id: 17 }]);
        let names = |rows: Vec<u32>| rows.into_iter().map(|r| ix.name(r).to_string()).collect::<Vec<_>>();
        assert_eq!(names(arrived(&ix, 100, 200, 10)), ["inside", "tie", "nocreated", "start"]);
        assert_eq!(names(arrived(&ix, 100, 200, 2)), ["inside", "tie"]);
        assert_eq!(names(arrived(&ix, 0, i64::MAX, 10))[..2], ["before", "end"], "dirs, empty and dead rows are skipped");
    }

    #[test]
    fn json_is_camel_case() {
        let h = DriveHistory { fill: vec![fill(1, 2)], ..DriveHistory::default() };
        let j = serde_json::to_string(&h).unwrap();
        assert!(j.contains("\"timeMs\":1") && j.contains("\"version\":1"));
        assert_eq!(serde_json::from_str::<DriveHistory>(&j).unwrap(), h);
    }

    #[test]
    fn prune_does_not_let_future_gone_files_push_out_real_ones() {
        // the clock was once set ahead: files seen then are dated after `now`
        let now = 1_000 * DAY_MS;
        let mut h = DriveHistory::default();
        for i in 0..GONE_KEEP as i64 {
            h.add_gone(GoneFile { path: format!("future{i}"), size: 1, seen_ms: now + (i + 1) * DAY_MS });
        }
        for i in 0..5 {
            h.add_gone(GoneFile { path: format!("real{i}"), size: 1, seen_ms: now - (i + 1) * DAY_MS });
        }
        h.prune(now);
        assert_eq!(h.gone.len(), GONE_KEEP);
        h.hide_future(now);
        assert_eq!(h.gone.len(), 5, "the real ones are all still there");
        assert!(h.gone.windows(2).all(|w| w[0].seen_ms <= w[1].seen_ms));
    }
}
