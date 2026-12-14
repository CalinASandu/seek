//! Auto-clean's rules, as plain functions: when a run is due, when the PC is quiet enough, what a
//! run takes (only kinds the user switched on that the catalog allows), and which of its own
//! Recycle Bin items are old enough to empty. The loop that acts on them is the app's.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::catalog;
use crate::history::Entry;
use crate::suggest::{FoundEntry, KindRow};

const DAY_MS: i64 = 86_400_000;
pub const WEEK_MS: i64 = 7 * DAY_MS;
/// No keyboard or mouse input for this long counts as idle.
pub const IDLE_MS: u64 = 5 * 60 * 1000;
/// Below this share of free space on the system drive, a run is due at most once a day.
pub const LOW_FREE: f64 = 0.10;
/// On battery, only above this charge.
pub const BATTERY_MIN: u8 = 50;

/// What the user chose, kept with the app's settings. Every kind starts off.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoSettings {
    /// Catalog kind ids switched on.
    pub kinds: Vec<String>,
    /// Auto-clean's own Recycle Bin items are emptied after this many days.
    pub empty_after_days: u32,
    /// When the last run ended (0 = never).
    pub last_run_ms: i64,
    /// When the last run started because space was low.
    pub last_low_run_ms: i64,
}

impl Default for AutoSettings {
    fn default() -> Self {
        AutoSettings { kinds: Vec::new(), empty_after_days: 14, last_run_ms: 0, last_low_run_ms: 0 }
    }
}

impl AutoSettings {
    /// Only ids of kinds the catalog lets auto-clean take, each once.
    pub fn cleaned(mut self) -> AutoSettings {
        let mut seen = std::collections::HashSet::new();
        self.kinds.retain(|k| catalog::kind(k).is_some_and(|c| c.auto_allowed) && seen.insert(k.clone()));
        self.empty_after_days = self.empty_after_days.clamp(1, 365);
        self
    }
}

/// True when a run should happen: a week since the last, or space below `LOW_FREE` and a day
/// since the last low-space run. A last run in the future (the clock was set back) counts as due.
/// Never with no kind switched on.
pub fn due(s: &AutoSettings, now_ms: i64, free_ratio: f64) -> bool {
    if s.kinds.is_empty() {
        return false;
    }
    let past = |t: i64, gap: i64| t > now_ms || now_ms.saturating_sub(t) >= gap;
    past(s.last_run_ms, WEEK_MS) || (free_ratio < LOW_FREE && past(s.last_low_run_ms, DAY_MS))
}

/// True when the PC is quiet enough: idle for `IDLE_MS`, and on AC power or above `BATTERY_MIN`.
/// A PC without a battery passes the power check.
pub fn can_run(idle_ms: u64, on_battery: bool, battery_pct: Option<u8>) -> bool {
    idle_ms >= IDLE_MS && (!on_battery || battery_pct.is_some_and(|p| p > BATTERY_MIN && p <= 100))
}

/// What a run takes: the items of kinds switched on that the catalog allows auto-clean for.
pub fn run_items(rows: &[KindRow], s: &AutoSettings) -> Vec<(String, FoundEntry)> {
    rows.iter()
        .filter(|r| s.kinds.contains(&r.kind) && catalog::kind(&r.kind).is_some_and(|k| k.auto_allowed && !k.needs_admin))
        .flat_map(|r| r.items.iter().map(|e| (r.kind.clone(), e.clone())))
        .collect()
}

/// Auto-clean's own items still in the Recycle Bin and older than `days`: moved by a run, not put
/// back, not deleted. Nothing removed by hand is ever here.
pub fn to_empty(entries: &[Entry], now_ms: i64, days: u32) -> Vec<&Entry> {
    let cut = now_ms - i64::from(days.max(1)) * DAY_MS;
    entries
        .iter()
        .filter(|e| e.run.is_some() && e.bin_path.is_some() && e.put_back_ms.is_none() && !e.deleted && e.time_ms <= cut)
        .collect()
}

/// Bytes auto-clean moved since `from_ms`, and how much of it is still in the Recycle Bin.
pub fn cleaned_since(entries: &[Entry], from_ms: i64) -> (u64, u64) {
    entries.iter().filter(|e| e.run.is_some() && e.time_ms >= from_ms && e.bin_path.is_some() && e.put_back_ms.is_none()).fold((0, 0), |(all, bin), e| {
        (all + e.size, bin + if e.deleted { 0 } else { e.size })
    })
}

/// Removes one auto-clean item from the Recycle Bin for good, only when the bin's own record of
/// it (`$I`) still says it is that item: the same original path, size, and a deletion time that
/// fits. Anything else is refused and stays in the bin.
pub fn purge(entry: &Entry) -> Result<(), String> {
    purge_with(entry, crate::recycle::purge_recorded)
}

fn purge_with(entry: &Entry, remove: fn(&Path, &str, u64, i64) -> Result<(), String>) -> Result<(), String> {
    if entry.run.is_none() || entry.deleted || entry.put_back_ms.is_some() {
        return Err("Only auto-clean's own items are emptied.".into());
    }
    let bin = Path::new(entry.bin_path.as_deref().ok_or("It is not in the Recycle Bin.")?);
    remove(bin, &entry.original_path, entry.size, entry.time_ms)
}

/// Records a run that reached every kind. One the user interrupted records nothing, so the kinds it
/// didn't reach run at the next idle moment.
pub fn finish(s: &mut AutoSettings, now: i64, free_ratio: f64, stopped: bool) {
    if stopped {
        return;
    }
    s.last_run_ms = now;
    if free_ratio < LOW_FREE {
        s.last_low_run_ms = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Why;

    /// `purge`, with the bin built in a temp folder instead of at a drive root.
    fn purge(e: &Entry) -> Result<(), String> {
        purge_with(e, crate::recycle::purge_at)
    }

    const NOW: i64 = 1_800_000_000_000;

    fn on(kinds: &[&str]) -> AutoSettings {
        AutoSettings { kinds: kinds.iter().map(|k| k.to_string()).collect(), ..AutoSettings::default() }
    }

    #[test]
    fn due_weekly_and_when_low_at_most_daily() {
        let mut s = on(&["temp"]);
        assert!(due(&s, NOW, 0.5), "never ran");
        s.last_run_ms = NOW - 6 * DAY_MS;
        assert!(!due(&s, NOW, 0.5));
        s.last_run_ms = NOW - WEEK_MS;
        assert!(due(&s, NOW, 0.5));
        s.last_run_ms = NOW - DAY_MS;
        s.last_low_run_ms = NOW - DAY_MS + 1;
        assert!(!due(&s, NOW, 0.05), "low, but a low run happened less than a day ago");
        s.last_low_run_ms = NOW - DAY_MS;
        assert!(due(&s, NOW, 0.05));
        assert!(!due(&s, NOW, 0.10), "exactly 10 % is not low");
    }

    #[test]
    fn a_clock_set_back_does_not_stop_auto_clean() {
        let mut s = on(&["temp"]);
        s.last_run_ms = NOW + 30 * DAY_MS;
        s.last_low_run_ms = NOW + 30 * DAY_MS;
        assert!(due(&s, NOW, 0.5));
    }

    #[test]
    fn never_due_with_nothing_on() {
        assert!(!due(&AutoSettings::default(), NOW, 0.01));
    }

    #[test]
    fn can_run_edges() {
        assert!(!can_run(IDLE_MS - 1, false, None));
        assert!(can_run(IDLE_MS, false, None), "a desktop without a battery");
        assert!(!can_run(IDLE_MS, true, Some(BATTERY_MIN)));
        assert!(can_run(IDLE_MS, true, Some(BATTERY_MIN + 1)));
        assert!(!can_run(IDLE_MS, true, None), "on battery with an unknown charge");
    }

    fn row(kind: &str) -> KindRow {
        let k = catalog::kind(kind).unwrap();
        KindRow {
            kind: kind.into(),
            name: k.name.into(),
            about: k.about.into(),
            size: 1,
            items: vec![FoundEntry { path: format!(r"C:\{kind}\x"), is_dir: false, size: 1, files: 1, newest_ms: 0 }],
            needs_admin: k.needs_admin,
            auto_allowed: k.auto_allowed,
        }
    }

    #[test]
    fn run_items_ignores_kinds_that_are_off_or_not_auto_allowed() {
        let rows = [row("temp"), row("browser-caches"), row("windows-temp")];
        let got = run_items(&rows, &on(&["temp", "windows-temp"]));
        let kinds: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(kinds, ["temp"]);
        let cleaned = on(&["windows-temp", "nope", "temp", "temp"]).cleaned();
        assert_eq!(cleaned.kinds, ["temp"]);
    }

    fn entry(n: u32, run: Option<&str>, days_ago: i64) -> Entry {
        Entry {
            id: format!("e{n}"),
            time_ms: NOW - days_ago * DAY_MS,
            original_path: format!(r"C:\x\{n}"),
            size: 10,
            why: Why::Clutter,
            bin_path: Some(format!(r"C:\$Recycle.Bin\S\$R{n}")),
            left_reason: None,
            put_back_ms: None,
            needs_admin: false,
            deleted: false,
            run: run.map(String::from),
        }
    }

    #[test]
    fn to_empty_only_takes_auto_clean_items_past_the_window() {
        let old = entry(1, Some("r"), 14);
        let new = entry(2, Some("r"), 13);
        let manual = entry(3, None, 30);
        let back = Entry { put_back_ms: Some(NOW), ..entry(4, Some("r"), 30) };
        let deleted = Entry { deleted: true, bin_path: None, ..entry(5, Some("r"), 30) };
        let left = Entry { bin_path: None, left_reason: Some("in use".into()), ..entry(6, Some("r"), 30) };
        let all = [old, new, manual, back, deleted, left];
        let ids: Vec<&str> = to_empty(&all, NOW, 14).iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["e1"]);
        assert!(purge(&all[2]).is_err(), "a removal by hand is never emptied");
    }

    /// A `$I` record (Windows 10+ form) for `original` of `size` bytes deleted at `deleted_ms`.
    fn info(original: &str, size: u64, deleted_ms: i64) -> Vec<u8> {
        let mut b = 2u64.to_le_bytes().to_vec();
        b.extend(size.to_le_bytes());
        b.extend((deleted_ms * 10_000 + 116_444_736_000_000_000).to_le_bytes());
        let path: Vec<u16> = original.encode_utf16().chain([0]).collect();
        b.extend((path.len() as u32).to_le_bytes());
        b.extend(path.iter().flat_map(|u| u.to_le_bytes()));
        b
    }

    fn fake_bin(dir: &Path, n: u32, original: &str, size: u64, deleted_ms: i64) -> Entry {
        let sid = dir.join(r"$Recycle.Bin\S-1-5-21-x");
        std::fs::create_dir_all(&sid).unwrap();
        std::fs::write(sid.join(format!("$Rab{n}.tmp")), vec![0u8; size as usize]).unwrap();
        std::fs::write(sid.join(format!("$Iab{n}.tmp")), info(original, size, deleted_ms)).unwrap();
        Entry { original_path: original.into(), size, bin_path: Some(sid.join(format!("$Rab{n}.tmp")).to_string_lossy().into_owned()), time_ms: deleted_ms, ..entry(n, Some("r"), 0) }
    }

    #[test]
    fn purge_removes_only_a_matching_item() {
        let d = tempfile::tempdir().unwrap();
        let ok = fake_bin(d.path(), 1, r"C:\Users\me\AppData\Local\Temp\a.tmp", 5, NOW);
        assert_eq!(purge(&ok), Ok(()));
        assert!(!Path::new(ok.bin_path.as_deref().unwrap()).exists());
        // The bin record says another size, another path, or a deletion far from Seek's record.
        let size = Entry { size: 6, ..fake_bin(d.path(), 2, r"C:\x\b.tmp", 5, NOW) };
        let path = Entry { original_path: r"C:\x\other.tmp".into(), ..fake_bin(d.path(), 3, r"C:\x\c.tmp", 5, NOW) };
        let time = Entry { time_ms: NOW - DAY_MS, ..fake_bin(d.path(), 4, r"C:\x\d.tmp", 5, NOW) };
        for e in [size, path, time] {
            assert!(purge(&e).is_err(), "{}", e.id);
            assert!(Path::new(e.bin_path.as_deref().unwrap()).exists(), "{} stays", e.id);
        }
        assert!(crate::recycle::bin_at_drive_root(Path::new(r"C:\$Recycle.Bin\S-1\$Rab.txt")));
        assert!(!crate::recycle::bin_at_drive_root(Path::new(r"C:\x\$Recycle.Bin\S-1\$Rab.txt")));
        assert!(super::purge(&ok).is_err(), "the real purge wants the bin at a drive root");
        let outside = Entry { bin_path: Some(d.path().join("$Rzz.tmp").to_string_lossy().into_owned()), ..entry(5, Some("r"), 0) };
        assert!(purge(&outside).is_err(), "only items inside a $Recycle.Bin folder");
    }

    #[test]
    fn cleaned_since_counts_what_is_still_in_the_bin() {
        let a = entry(1, Some("r"), 3);
        let b = entry(2, None, 3);
        let c = Entry { put_back_ms: Some(NOW), ..entry(3, Some("r"), 3) };
        assert_eq!(cleaned_since(&[a, b, c], NOW - 30 * DAY_MS), (10, 10));
    }

    #[test]
    fn a_run_the_user_interrupted_is_still_due() {
        let now = 30 * WEEK_MS;
        let mut s = on(&["temp", "browser-caches"]);
        finish(&mut s, now, 0.05, true);
        assert!(due(&s, now + 60_000, 0.5), "the kinds it didn't reach run at the next idle moment");
        finish(&mut s, now, 0.05, false);
        assert_eq!((s.last_run_ms, s.last_low_run_ms), (now, now));
        assert!(!due(&s, now + 60_000, 0.05));
        finish(&mut s, now + WEEK_MS, 0.5, false);
        assert_eq!((s.last_run_ms, s.last_low_run_ms), (now + WEEK_MS, now), "space wasn't low this time");
    }

    #[test]
    fn zero_days_never_empties_at_once() {
        let fresh = [entry(1, Some("r"), 0)];
        assert!(to_empty(&fresh, NOW, 0).is_empty());
    }

    #[test]
    fn an_item_already_gone_from_the_bin_counts_as_emptied() {
        let d = tempfile::tempdir().unwrap();
        let e = fake_bin(d.path(), 7, r"C:\x\g.tmp", 5, NOW);
        std::fs::remove_file(e.bin_path.as_deref().unwrap()).unwrap();
        assert_eq!(purge(&e), Ok(()), "$R gone, $I left: the record goes too");
        assert!(!Path::new(e.bin_path.as_deref().unwrap()).with_file_name("$Iab7.tmp").exists());
        assert_eq!(purge(&e), Ok(()), "both gone: the user emptied it");
    }

    #[test]
    fn a_bin_path_with_dot_dot_or_odd_battery_is_refused() {
        let e = Entry { bin_path: Some(r"C:\$Recycle.Bin\S\..\..\Users\me\$Rx.txt".into()), ..entry(8, Some("r"), 30) };
        assert!(purge(&e).is_err());
        assert!(!can_run(IDLE_MS, true, Some(255)));
        let s = AutoSettings { last_run_ms: i64::MIN, last_low_run_ms: i64::MIN, ..on(&["temp"]) };
        assert!(due(&s, NOW, 0.5));
    }
}

