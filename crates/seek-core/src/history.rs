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

/// Bytes that arrived in one calendar month (UTC), per folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PastMonth {
    pub month_ms: i64,
    pub folders: Vec<(String, u64)>,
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

/// Month by month, how many bytes of the live files arrived, per deepest tracked folder holding them (else "").
/// A file counts at the earlier of its creation and modification time (a copy is created after it was modified).
pub fn past(ix: &DeviceIndex, folders: &[String]) -> Vec<PastMonth> {
    let wanted: Vec<&str> = folders.iter().filter(|f| !f.is_empty()).map(String::as_str).collect();
    let rows = ix.find_folders("", &wanted);
    let slot: HashMap<u32, &str> = rows.iter().zip(&wanted).filter_map(|(r, &p)| r.map(|r| (r, p))).collect();
    let mut months: BTreeMap<i64, HashMap<&str, u64>> = BTreeMap::new();
    for r in 0..ix.len() as u32 {
        if !ix.is_alive(r) || ix.is_dir(r) || ix.size(r) == 0 {
            continue;
        }
        let when = match (ix.created(r), ix.modified(r)) {
            (c, m) if c > 0 && m > 0 => c.min(m),
            (c, m) => c.max(m),
        };
        if when <= 0 {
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
    }
    months
        .into_iter()
        .map(|(month_ms, by)| {
            let mut folders: Vec<(String, u64)> = by.into_iter().map(|(f, b)| (f.to_string(), b)).collect();
            folders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            PastMonth { month_ms, folders }
        })
        .collect()
}

impl DriveHistory {
    /// Adds a fill sample unless it is from the past of the last one (clock jump), from the future of `now_ms`, or
    /// within `FILL_EVERY_MS` of the last one with `used` moved by less than 1 % of the drive. Returns whether kept.
    pub fn add_fill(&mut self, s: FillSample, now_ms: i64) -> bool {
        if s.time_ms > now_ms {
            return false;
        }
        if let Some(last) = self.fill.last() {
            if s.time_ms < last.time_ms {
                return false;
            }
            let moved = last.used.abs_diff(s.used);
            let big = moved > 0 && u128::from(moved) * 100 >= u128::from(s.total.max(last.total));
            if s.time_ms - last.time_ms < FILL_EVERY_MS && !big {
                return false;
            }
        }
        self.fill.push(s);
        true
    }

    /// One snapshot per UTC day: a second one the same day replaces the first; one older than the newest is dropped.
    pub fn add_folders(&mut self, s: FolderSnapshot) -> bool {
        let day = day_of(s.day_ms);
        match self.folders.last() {
            Some(last) if day_of(last.day_ms) > day => false,
            Some(last) if day_of(last.day_ms) == day => {
                *self.folders.last_mut().unwrap() = s;
                true
            }
            _ => {
                self.folders.push(s);
                true
            }
        }
    }

    pub fn add_gone(&mut self, g: GoneFile) {
        self.gone.push(g);
    }

    /// Fill: everything within `DENSE_DAYS`, then the last sample of each day. Folders: daily within `DENSE_DAYS`,
    /// then the last of each week. Gone files: the newest `GONE_KEEP`.
    pub fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms - DENSE_DAYS * DAY_MS;
        thin(&mut self.fill, |s| s.time_ms, cutoff, 1);
        thin(&mut self.folders, |s| s.day_ms, cutoff, WEEK_DAYS);
        self.gone.sort_by_key(|g| g.seen_ms);
        let extra = self.gone.len().saturating_sub(GONE_KEEP);
        self.gone.drain(..extra);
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
    fn fill_drops_the_past_and_the_too_soon() {
        let mut h = DriveHistory::default();
        assert!(h.add_fill(fill(10 * H, 500), 100 * H));
        assert!(!h.add_fill(fill(9 * H, 600), 100 * H), "earlier than the last: clock jump");
        assert!(!h.add_fill(fill(12 * H, 505), 100 * H), "within 6 h and used moved 0.5 %");
        assert!(h.add_fill(fill(12 * H, 510), 100 * H), "within 6 h but used moved 1 %");
        assert!(!h.add_fill(fill(17 * H, 510), 100 * H), "5 h after the last");
        assert!(h.add_fill(fill(18 * H, 510), 100 * H), "6 h after the last");
        assert!(!h.add_fill(fill(200 * H, 510), 100 * H), "after now: clock jump");
        assert_eq!(h.fill.len(), 3);
    }

    #[test]
    fn one_folder_snapshot_per_utc_day() {
        let mut h = DriveHistory::default();
        let snap = |day_ms: i64, b: u64| FolderSnapshot { day_ms, folders: vec![("".into(), b)] };
        assert!(h.add_folders(snap(DAY_MS * 5, 1)));
        assert!(h.add_folders(snap(DAY_MS * 5 + 3 * H, 2)));
        assert_eq!(h.folders, vec![snap(DAY_MS * 5 + 3 * H, 2)], "same day replaced");
        assert!(h.add_folders(snap(DAY_MS * 6, 3)));
        assert!(!h.add_folders(snap(DAY_MS * 5, 4)), "older day dropped");
        assert_eq!(h.folders.len(), 2);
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
                file(11, 2, "copy.bin", 20, DEC_2023 + 3 * day, NOV_2023 + 2 * day), // copied: created > modified
                file(12, 3, "g.bin", 30, DEC_2023 + day, DEC_2023 + 2 * day),
                file(13, 0, "root.bin", 40, NOV_2023 + 5 * day, NOV_2023 + 5 * day),
                file(14, 2, "nodate.bin", 50, 0, -1),
                file(15, 3, "only_mod.bin", 7, 0, DEC_2023 + day),
            ],
        );
        let got = past(&ix, &["\\Users".to_string(), "\\users\\ALICE".to_string(), "\\Games".to_string()]);
        let f = |a: &str, b: u64| (a.to_string(), b);
        assert_eq!(
            got,
            vec![
                PastMonth { month_ms: NOV_2023, folders: vec![f("", 40), f("\\users\\ALICE", 30)] },
                PastMonth { month_ms: DEC_2023, folders: vec![f("\\Games", 37)] },
            ]
        );
    }

    #[test]
    fn json_is_camel_case() {
        let h = DriveHistory { fill: vec![fill(1, 2)], ..DriveHistory::default() };
        let j = serde_json::to_string(&h).unwrap();
        assert!(j.contains("\"timeMs\":1") && j.contains("\"version\":1"));
        assert_eq!(serde_json::from_str::<DriveHistory>(&j).unwrap(), h);
    }
}
