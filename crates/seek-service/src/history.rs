//! Storage history of own drives: fill samples, daily folder snapshots and big files that went away, one small JSON
//! file per drive (`<data dir>\history\<device-id>.json`, written temp + rename). Nothing is kept in memory but a few
//! timestamps; a drive's history is read from its file when asked for and rewritten when something new is recorded.
//! History never loads a parked index: folder snapshots only look at indexes that are loaded anyway.
//!
//! Folder paths are stored and sent as full paths (`C:\Users\me`); `seek_core::history` works mount-relative.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use seek_core::history::{
    arrived, landed, past, tracked_folders, Past, DriveHistory, FillSample, FolderSnapshot, GoneFile, PastMonth,
    FILL_EVERY_MS, GONE_MIN_BYTES,
};
use seek_core::{materialize, Change, Device, DeviceId, DeviceIndex, Hit, ResultRow, SearchDevice};

use crate::state::{now_ms, State};

const DAY_MS: i64 = 86_400_000;

type PastKey = (DeviceId, u64, u64, usize);

pub struct HistoryStore {
    dir: PathBuf,
    /// One writer at a time (read-modify-write of a file).
    io: Mutex<()>,
    /// When a drive's next fill sample is due (connect and start always sample).
    fill_due: Mutex<HashMap<DeviceId, i64>>,
    /// The UTC day (days since the epoch) of each drive's newest folder snapshot, once known.
    snapped: Mutex<HashMap<DeviceId, i64>>,
    /// The last rebuilt past, for the index version it was computed from.
    past: Mutex<Option<(PastKey, Arc<Past>)>>,
}

impl HistoryStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("history"),
            io: Mutex::new(()),
            fill_due: Mutex::new(HashMap::new()),
            snapped: Mutex::new(HashMap::new()),
            past: Mutex::new(None),
        }
    }

    fn path(&self, id: DeviceId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// The drive's stored history; empty when there is none or the file is unreadable.
    pub fn read(&self, id: DeviceId) -> DriveHistory {
        let _io = self.io.lock().unwrap();
        self.read_file(id)
    }

    fn read_file(&self, id: DeviceId) -> DriveHistory {
        std::fs::read(self.path(id))
            .ok()
            .and_then(|b| serde_json::from_slice::<DriveHistory>(&b).ok())
            .unwrap_or_default()
    }

    /// Reads, changes and (when `f` says something changed) prunes and writes the drive's file.
    fn update(&self, id: DeviceId, now_ms: i64, f: impl FnOnce(&mut DriveHistory) -> bool) {
        let _io = self.io.lock().unwrap();
        let mut h = self.read_file(id);
        if !f(&mut h) {
            return;
        }
        h.prune(now_ms);
        if let Err(e) = self.write_file(id, &h) {
            tracing::warn!("saving history of {id} failed: {e}");
        }
    }

    fn write_file(&self, id: DeviceId, h: &DriveHistory) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path(id);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(h)?)?;
        std::fs::rename(&tmp, &path)
    }

    /// Notes a drive's fill. `force` (service start, drive connecting) samples now; otherwise only once the
    /// drive's 6 h are up. `DriveHistory::add_fill` still drops what is too close to the last sample.
    pub fn record_fill(&self, id: DeviceId, total: u64, free: u64, now: i64, force: bool) {
        if total == 0 {
            return;
        }
        {
            let mut due = self.fill_due.lock().unwrap();
            if !force && due.get(&id).is_some_and(|&t| now < t && t <= now + FILL_EVERY_MS) {
                return;
            }
            due.insert(id, now + FILL_EVERY_MS);
        }
        let s = FillSample { time_ms: now, used: total.saturating_sub(free), total };
        self.update(id, now, |h| h.add_fill(s, now));
    }

    pub fn record_gone(&self, id: DeviceId, files: Vec<GoneFile>, now: i64) {
        if files.is_empty() {
            return;
        }
        self.update(id, now, |h| {
            files.into_iter().for_each(|g| h.add_gone(g));
            true
        });
    }

    /// Whether the drive still needs today's folder snapshot.
    pub fn snapshot_due(&self, id: DeviceId, now: i64) -> bool {
        let known = self.snapped.lock().unwrap().get(&id).copied();
        let day = known.unwrap_or_else(|| {
            // the newest up to today: one dated later was taken while the clock was ahead
            let today = now.div_euclid(DAY_MS);
            let last = self.read(id).folders.iter().rev().map(|s| s.day_ms.div_euclid(DAY_MS)).find(|&d| d <= today);
            let last = last.unwrap_or(i64::MIN);
            self.snapped.lock().unwrap().insert(id, last);
            last
        });
        // a snapshot dated later was taken while the clock was ahead: it must not hold today's back
        day != now.div_euclid(DAY_MS)
    }

    pub fn record_folders(&self, id: DeviceId, folders: Vec<(String, u64)>, now: i64) {
        self.update(id, now, |h| h.add_folders(FolderSnapshot { day_ms: now, folders }));
        self.snapped.lock().unwrap().insert(id, now.div_euclid(DAY_MS));
    }

    pub fn forget(&self, id: DeviceId) {
        let _ = std::fs::remove_file(self.path(id));
        self.fill_due.lock().unwrap().remove(&id);
        self.snapped.lock().unwrap().remove(&id);
    }
}

fn mount_prefix(mount: &str) -> &str {
    mount.trim_end_matches('\\')
}

/// `"" ` stays; `\Users\me` on `C:\` becomes `C:\Users\me`.
fn full(mount: &str, rel: String) -> String {
    if rel.is_empty() {
        rel
    } else {
        format!("{}{rel}", mount_prefix(mount))
    }
}

/// Whether `path` is `folder` or inside it (both full paths).
fn inside(path: &str, folder: &str) -> bool {
    let (p, f) = (path.to_lowercase(), folder.trim_end_matches('\\').to_lowercase());
    p == f || p.strip_prefix(&f).is_some_and(|rest| rest.starts_with('\\'))
}

/// Folds the bytes of folders inside `hidden` into the "everything else" entry and drops the big files seen in
/// them, so no name of another user's folder leaves the service.
fn hide(folders: &mut Vec<(String, u64)>, hidden: &[String]) {
    let mut moved = 0u64;
    folders.retain(|(p, b)| {
        let secret = !p.is_empty() && hidden.iter().any(|h| inside(p, h));
        if secret {
            moved += b;
        }
        !secret
    });
    if moved == 0 {
        return;
    }
    match folders.iter_mut().find(|(p, _)| p.is_empty()) {
        Some((_, b)) => *b += moved,
        None => folders.push((String::new(), moved)),
    }
}

/// Big files `changes` delete from `ix` (alive, not folders), with full paths.
fn big_deletes(ix: &DeviceIndex, mount: &str, changes: &[Change], now: i64) -> Vec<GoneFile> {
    changes
        .iter()
        .filter_map(|c| match c {
            Change::Delete { id } => ix.row_of(*id),
            Change::Upsert(_) => None,
        })
        .filter(|&r| ix.is_alive(r) && !ix.is_dir(r) && ix.size(r) >= GONE_MIN_BYTES)
        .map(|r| GoneFile { path: ix.full_path(r, mount), size: ix.size(r), seen_ms: now })
        .collect()
}

/// Big files of `old` that `new` no longer has (matched by id, so only for indexes with stable ids).
fn big_losses(old: &DeviceIndex, new: &DeviceIndex, mount: &str, now: i64) -> Vec<GoneFile> {
    (0..old.len() as u32)
        .filter(|&r| old.is_alive(r) && !old.is_dir(r) && old.size(r) >= GONE_MIN_BYTES)
        .filter(|&r| new.row_of(old.id(r)).is_none_or(|n| !new.is_alive(n)))
        .map(|r| GoneFile { path: old.full_path(r, mount), size: old.size(r), seen_ms: now })
        .collect()
}

impl State {
    fn mount_of(&self, id: DeviceId) -> String {
        self.device(id).map(|d| d.last_mount_point).unwrap_or_default()
    }

    /// Records the big files `changes` are about to delete from `ix` (call before applying them). Own devices only.
    pub(crate) fn note_deletes(&self, id: DeviceId, ix: &DeviceIndex, changes: &[Change]) {
        if !changes.iter().any(|c| matches!(c, Change::Delete { .. })) || !self.is_own_device(id) {
            return;
        }
        let now = now_ms();
        let gone = big_deletes(ix, &self.mount_of(id), changes, now);
        self.history.record_gone(id, gone, now);
    }

    /// Records the big files a full rescan's `new` index lost against the index in memory (call before replacing it).
    /// A parked index is not loaded for this, and indexes whose ids are not stable (no USN journal) are not compared.
    pub(crate) fn note_replaced(&self, id: DeviceId, new: &DeviceIndex) {
        if !self.is_own_device(id) || new.checkpoint.is_none() {
            return;
        }
        let Some(old) = self.indexes.read().unwrap().get(&id).cloned() else { return };
        let old = old.read().unwrap();
        if old.checkpoint.is_none() {
            return;
        }
        let now = now_ms();
        let gone = big_losses(&old, new, &self.mount_of(id), now);
        drop(old);
        self.history.record_gone(id, gone, now);
    }

    /// Samples a present own volume's fill (see [`HistoryStore::record_fill`]).
    pub(crate) fn note_fill(&self, id: DeviceId, total: u64, free: u64, force: bool) {
        self.history.record_fill(id, total, free, now_ms(), force);
    }

    /// Once a day per own drive whose index is in memory anyway: stores the tracked folders' sizes. Never loads
    /// an index and does not count as using one. Totals come from (and fill) the Space cache.
    pub fn snapshot_folders(&self) {
        let now = now_ms();
        let loaded: Vec<(DeviceId, crate::state::SharedIndex)> =
            self.indexes.read().unwrap().iter().map(|(id, ix)| (*id, ix.clone())).collect();
        for (id, ix) in loaded {
            let Some(d) = self.device(id) else { continue };
            if !self.is_own_device(id) || self.scanning.lock().unwrap().contains_key(&id) {
                continue;
            }
            if !self.history.snapshot_due(id, now) {
                continue;
            }
            let ix = ix.read().unwrap();
            if ix.live_count() == 0 {
                continue;
            }
            let totals = self.space_totals(&d, &ix, "", None);
            let folders: Vec<(String, u64)> = tracked_folders(&ix, &totals, d.total_bytes)
                .into_iter()
                .map(|(p, b)| (full(&d.last_mount_point, p), b))
                .collect();
            drop(ix);
            self.history.record_folders(id, folders, now);
        }
    }

    /// `HistoryGet`: the drive's history from `from_ms` on, without other users' folders. Another PC's drive, an
    /// app-fed one or an unknown one has none.
    pub fn history_get(&self, id: DeviceId, from_ms: i64, sid: &str, elevated: bool, own_hidden: &[String]) -> DriveHistory {
        let Some(d) = self.own_drive(id) else { return DriveHistory::default() };
        let mut h = self.history.read(id);
        h.hide_future(now_ms());
        h.fill.retain(|s| s.time_ms >= from_ms);
        h.folders.retain(|s| s.day_ms >= from_ms);
        h.gone.retain(|g| g.seen_ms >= from_ms);
        let hidden = self.hidden_for(&d, sid, elevated, own_hidden);
        if !hidden.is_empty() {
            h.folders.iter_mut().for_each(|s| hide(&mut s.folders, &hidden));
            h.gone.retain(|g| !hidden.iter().any(|x| inside(&g.path, x)));
        }
        h
    }

    /// `HistoryPast`: how today's files arrived, month by month, and how much has no date to trust. Loads the
    /// drive's index like the Space view does.
    pub fn history_past(&self, id: DeviceId, sid: &str, elevated: bool, own_hidden: &[String]) -> Past {
        let Some(d) = self.own_drive(id) else { return Past::default() };
        self.ensure_loaded(&[id], "history of the past");
        let Some(ix) = self.indexes.read().unwrap().get(&id).cloned() else { return Past::default() };
        let ix = ix.read().unwrap();
        let key = (id, ix.epoch(), ix.version(), ix.len());
        let cached = self.history.past.lock().unwrap().as_ref().filter(|(k, _)| *k == key).map(|(_, m)| m.clone());
        let months = cached.unwrap_or_else(|| {
            let totals = self.space_totals(&d, &ix, "", None);
            let rel: Vec<String> = tracked_folders(&ix, &totals, d.total_bytes).into_iter().map(|(p, _)| p).collect();
            let months = Arc::new(past(&ix, &rel, now_ms()));
            *self.history.past.lock().unwrap() = Some((key, months.clone()));
            months
        });
        drop(ix);
        let hidden = self.hidden_for(&d, sid, elevated, own_hidden);
        let shown = months
            .months
            .iter()
            .map(|m| {
                let mut folders: Vec<(String, u64)> =
                    m.folders.iter().map(|(p, b)| (full(&d.last_mount_point, p.clone()), *b)).collect();
                hide(&mut folders, &hidden);
                PastMonth { month_ms: m.month_ms, folders, days: m.days.clone() }
            })
            .collect();
        Past { months: shown, ..*months }
    }

    /// `HistoryInside`: the deepest folders inside `path` where files that arrived in [`from_ms`, `to_ms`) landed, at most 6.
    /// Nothing for a folder in, or a result inside, another user's hidden folders. Loads the drive's index.
    #[allow(clippy::too_many_arguments)]
    pub fn history_inside(
        &self,
        id: DeviceId,
        path: &str,
        from_ms: i64,
        to_ms: i64,
        sid: &str,
        elevated: bool,
        own_hidden: &[String],
    ) -> Vec<(String, u64)> {
        let Some(d) = self.own_drive(id) else { return Vec::new() };
        let hidden = self.hidden_for(&d, sid, elevated, own_hidden);
        if hidden.iter().any(|h| inside(path, h)) {
            return Vec::new();
        }
        self.ensure_loaded(&[id], "history of a folder");
        let Some(ix) = self.indexes.read().unwrap().get(&id).cloned() else { return Vec::new() };
        let ix = ix.read().unwrap();
        let mount = &d.last_mount_point;
        let root = if path.trim_end_matches('\\').eq_ignore_ascii_case(mount_prefix(mount)) {
            None
        } else {
            match ix.find_folders(mount, &[path]).pop().flatten() {
                Some(r) => Some(r),
                None => return Vec::new(),
            }
        };
        landed(&ix, root, from_ms, to_ms, 6)
            .into_iter()
            .map(|(r, b)| (ix.full_path(r, mount), b))
            .filter(|(p, _)| !hidden.iter().any(|h| inside(p, h)))
            .collect()
    }

    /// `HistoryDay`: where the files that arrived in `[from_ms, to_ms)` landed (at most 6 folders) and the 50 biggest of
    /// them, without anything inside another user's hidden folders. Loads the drive's index.
    pub fn history_day(
        &self,
        id: DeviceId,
        from_ms: i64,
        to_ms: i64,
        sid: &str,
        elevated: bool,
        own_hidden: &[String],
    ) -> (Vec<(String, u64)>, Vec<ResultRow>) {
        let Some(d) = self.own_drive(id) else { return (Vec::new(), Vec::new()) };
        let hidden = self.hidden_for(&d, sid, elevated, own_hidden);
        self.ensure_loaded(&[id], "history of a day");
        let Some(ix) = self.indexes.read().unwrap().get(&id).cloned() else { return (Vec::new(), Vec::new()) };
        let ix = ix.read().unwrap();
        let mount = &d.last_mount_point;
        let folders = landed(&ix, None, from_ms, to_ms, 6)
            .into_iter()
            .map(|(r, b)| (ix.full_path(r, mount), b))
            .filter(|(p, _)| !hidden.iter().any(|h| inside(p, h)))
            .collect();
        let devs = [SearchDevice { device: &d, index: &ix, mount, online: true, pc: "" }];
        let files = arrived(&ix, from_ms, to_ms, 50)
            .into_iter()
            .map(|row| materialize(&devs, Hit { dev: 0, row }))
            .filter(|f| !hidden.iter().any(|h| inside(&f.full_path, h)))
            .collect();
        (folders, files)
    }

    /// The device when it is a drive of this PC that history covers.
    fn own_drive(&self, id: DeviceId) -> Option<Device> {
        self.device(id).filter(|d| d.indexed_by_host == self.host_id() && d.kind != seek_core::DeviceKind::Network)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use seek_core::{synth_index, Checkpoint, RawEntry, ATTR_DIRECTORY};

    use super::*;
    use crate::state::Config;
    use crate::test_support::{volume, NoVolumes};

    const MB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MB;
    const H: i64 = 3_600_000;

    fn open(dir: &Path) -> Arc<State> {
        let cfg = Config { data_dir: dir.to_path_buf(), pipe_name: String::new(), sync: None, idle_unload: None };
        State::load(cfg, Arc::new(NoVolumes)).unwrap()
    }

    fn folder(id: u64, parent: u64, name: &str) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size: 0, modified: 5, created: 5, attrs: ATTR_DIRECTORY }
    }

    fn file(id: u64, parent: u64, name: &str, size: u64) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size, modified: 1_700_000_000_000, created: 1_700_000_000_000, attrs: 0 }
    }

    /// T:\ with Users\{me, bob} (2 GiB each), Games\big.bin 200 MB, Games\small.bin 50 MB.
    fn drive() -> DeviceIndex {
        DeviceIndex::from_raw(
            0,
            vec![
                folder(1, 0, "Users"),
                folder(2, 1, "me"),
                folder(3, 1, "bob"),
                folder(4, 0, "Games"),
                file(10, 2, "m.bin", 2 * GIB),
                file(11, 3, "b.bin", 2 * GIB),
                file(12, 4, "big.bin", 200 * MB),
                file(13, 4, "small.bin", 50 * MB),
            ],
        )
    }

    fn own_device(state: &Arc<State>) -> DeviceId {
        let id = crate::monitor::register_volume(state, &volume());
        state.replace_index(id, drive());
        state.save_index(id);
        id
    }

    #[test]
    fn deleting_a_big_file_records_it_and_a_small_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = own_device(&state);
        state.apply_changes(id, &[Change::Delete { id: 13 }], None);
        assert!(state.history.read(id).gone.is_empty(), "50 MB is below the line");
        state.apply_changes(id, &[Change::Delete { id: 12 }], None);
        let gone = state.history.read(id).gone;
        assert_eq!(gone.len(), 1);
        assert_eq!((gone[0].path.as_str(), gone[0].size), ("T:\\Games\\big.bin", 200 * MB));
    }

    #[test]
    fn a_replayed_journal_records_what_it_deletes_and_a_full_rescan_what_it_lost() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = own_device(&state);
        // Parked, then deleted while parked: the delete is only journaled, and noted when the index loads.
        assert_eq!(state.park_idle(std::time::Duration::ZERO), 1);
        state.apply_changes(id, &[Change::Delete { id: 12 }], None);
        assert!(state.history.read(id).gone.is_empty(), "nothing is loaded for history");
        state.ensure_loaded(&[id], "test");
        assert_eq!(state.history.read(id).gone.len(), 1);
        // A rescan whose result lacks the big folder of 2 GiB files.
        let mut old = drive();
        old.checkpoint = Some(Checkpoint { journal_id: 1, next_usn: 1 });
        let mut new = DeviceIndex::from_raw(0, vec![folder(1, 0, "Users"), folder(2, 1, "me"), file(10, 2, "m.bin", 2 * GIB)]);
        new.checkpoint = old.checkpoint;
        let lost: Vec<String> = big_losses(&old, &new, "T:\\", 5).into_iter().map(|g| g.path).collect();
        assert_eq!(lost, ["T:\\Users\\bob\\b.bin", "T:\\Games\\big.bin"]);
    }

    #[test]
    fn a_parked_drive_gets_no_snapshot_and_stays_parked() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = own_device(&state);
        state.ensure_loaded(&[id], "test");
        assert_eq!(state.park_idle(std::time::Duration::ZERO), 1);
        state.snapshot_folders();
        assert!(!state.indexes.read().unwrap().contains_key(&id), "the tick did not load it");
        assert!(state.history.read(id).folders.is_empty());
        // Loaded: one snapshot, once a day.
        state.ensure_loaded(&[id], "test");
        state.snapshot_folders();
        state.snapshot_folders();
        let h = state.history.read(id);
        assert_eq!(h.folders.len(), 1);
        let paths: Vec<&str> = h.folders[0].folders.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"T:\\Users\\me") && paths.contains(&"T:\\Users\\bob") && paths.contains(&""), "{paths:?}");
    }

    #[test]
    fn another_users_folders_are_not_sent_to_a_plain_client() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = own_device(&state);
        state.ensure_loaded(&[id], "test");
        state.snapshot_folders();
        state.history.record_gone(id, vec![GoneFile { path: "T:\\Users\\bob\\x.iso".into(), size: GIB, seen_ms: 9 }], 9);
        let hidden = vec!["T:\\Users\\bob".to_string()];
        let total = |h: &DriveHistory| h.folders[0].folders.iter().map(|(_, b)| b).sum::<u64>();
        let plain = state.history_get(id, 0, "S-1", false, &hidden);
        let admin = state.history_get(id, 0, "S-1", true, &[]);
        assert!(plain.folders[0].folders.iter().all(|(p, _)| !p.to_lowercase().contains("bob")));
        assert!(plain.gone.is_empty() && admin.gone.len() == 1);
        assert!(admin.folders[0].folders.iter().any(|(p, _)| p == "T:\\Users\\bob"));
        assert_eq!(total(&plain), total(&admin), "bob's bytes moved to the rest");
        let months = state.history_past(id, "S-1", false, &hidden).months;
        assert!(!months.is_empty());
        assert!(months.iter().flat_map(|m| &m.folders).all(|(p, _)| !p.to_lowercase().contains("bob")));
        let months = state.history_past(id, "S-1", true, &[]).months;
        assert!(months.iter().flat_map(|m| &m.folders).any(|(p, _)| p == "T:\\Users\\bob"));
        // Inside a folder: bob's sub-folder is left out for a plain client, and his folder itself answers nothing.
        let inside_users = |elevated, hidden: &[String]| state.history_inside(id, "T:\\Users", 0, i64::MAX, "S-1", elevated, hidden);
        let mut all = inside_users(true, &[]);
        all.sort();
        assert_eq!(all, [("T:\\Users\\bob".to_string(), 2 * GIB), ("T:\\Users\\me".to_string(), 2 * GIB)]);
        assert_eq!(inside_users(false, &hidden), [("T:\\Users\\me".to_string(), 2 * GIB)]);
        assert!(state.history_inside(id, "T:\\Users\\bob", 0, i64::MAX, "S-1", false, &hidden).is_empty());
        let drive: Vec<String> = state.history_inside(id, "T:\\", 0, i64::MAX, "S-1", true, &[]).into_iter().map(|(p, _)| p).collect();
        assert_eq!(drive, ["T:\\Users", "T:\\Games"], "the drive: Users stays (split half and half), Games");
        assert!(state.history_inside(id, "T:\\Nope", 0, i64::MAX, "S-1", true, &[]).is_empty());
    }

    #[test]
    fn a_day_lists_its_biggest_files_without_another_users() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = own_device(&state);
        let hidden = vec!["T:\\Users\\bob".to_string()];
        let day = |from, to, elevated, hidden: &[String]| state.history_day(id, from, to, "S-1", elevated, hidden);
        let (folders, files) = day(0, i64::MAX, true, &[]);
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["m.bin", "b.bin", "big.bin", "small.bin"], "largest first, ties by row");
        assert_eq!(files[0].full_path, "T:\\Users\\me\\m.bin");
        assert_eq!(folders.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["T:\\Users", "T:\\Games"]);
        let (folders, files) = day(0, i64::MAX, false, &hidden);
        assert!(files.iter().all(|f| f.name != "b.bin") && files.len() == 3);
        assert!(folders.iter().all(|(p, _)| !p.to_lowercase().contains("bob")));
        assert!(day(0, 1_700_000_000_000, true, &[]).1.is_empty(), "the window's end is exclusive");
        assert_eq!(day(1_700_000_000_000, 1_700_000_000_001, true, &[]).1.len(), 4);
    }

    #[test]
    fn a_new_device_never_reads_anothers_file_and_other_drives_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let old = own_device(&state);
        state.history.record_fill(old, 100, 50, 10 * H, true);
        assert_eq!(state.history_get(old, 0, "", true, &[]).fill.len(), 1);
        let fresh = uuid::Uuid::new_v4();
        assert_eq!(state.history.read(fresh), DriveHistory::default());
        assert_eq!(state.history_get(fresh, 0, "", true, &[]), DriveHistory::default(), "unknown device");
        state.registry.write().unwrap().get_mut(old).unwrap().indexed_by_host = uuid::Uuid::new_v4();
        assert_eq!(state.history_get(old, 0, "", true, &[]), DriveHistory::default(), "another PC's drive");
        assert!(state.history_past(old, "", true, &[]).months.is_empty());
    }

    #[test]
    fn restarts_do_not_add_samples_inside_six_hours() {
        let dir = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        for n in 0..10 {
            // each "restart" is a fresh store (nothing in memory), sampling at start with the same fill
            let store = HistoryStore::new(dir.path());
            store.record_fill(id, 1000, 500, 100 * H + n * 60_000, true);
            store.record_fill(id, 1000, 500, 100 * H + n * 60_000 + 1, false);
        }
        assert_eq!(HistoryStore::new(dir.path()).read(id).fill.len(), 1);
        let store = HistoryStore::new(dir.path());
        store.record_fill(id, 1000, 500, 107 * H, true);
        assert_eq!(store.read(id).fill.len(), 2, "6 h later it samples again");
        store.record_fill(id, 1000, 500, 108 * H, false);
        store.record_fill(id, 1000, 100, 108 * H + 5, true);
        assert_eq!(store.read(id).fill.len(), 3, "a connect with a changed fill counts");
        store.record_fill(id, 1000, 100, 50 * H, true);
        assert_eq!(store.read(id).fill.len(), 4, "a clock jump back goes in its place, so nothing stops");
        assert!(store.read(id).fill.windows(2).all(|w| w[0].time_ms <= w[1].time_ms));
    }

    #[test]
    fn a_snapshot_from_a_clock_set_ahead_does_not_stop_the_daily_ones() {
        let dir = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        let store = HistoryStore::new(dir.path());
        store.record_folders(id, vec![], 900 * DAY_MS);
        for day in [10, 11] {
            // a fresh store each day, as after a restart, reads the newest snapshot from the file
            let store = HistoryStore::new(dir.path());
            assert!(store.snapshot_due(id, day * DAY_MS + H), "day {day} is due");
            store.record_folders(id, vec![], day * DAY_MS + H);
            assert!(!store.snapshot_due(id, day * DAY_MS + 2 * H), "and done once taken");
            assert!(!HistoryStore::new(dir.path()).snapshot_due(id, day * DAY_MS + 3 * H), "also after a restart");
        }
        let days: Vec<i64> = store.read(id).folders.iter().map(|s| s.day_ms / DAY_MS).collect();
        assert_eq!(days, [10, 11, 900]);
    }

    #[test]
    fn a_clock_set_ahead_and_back_in_a_running_service_does_not_stop_sampling() {
        let dir = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4();
        let store = HistoryStore::new(dir.path());
        // the clock was a year ahead for one tick, then corrected, with the service running throughout
        store.record_fill(id, 1000, 500, 1000 * DAY_MS, false);
        store.record_folders(id, vec![], 1000 * DAY_MS);
        let today = 635 * DAY_MS + 100 * H;
        store.record_fill(id, 1000, 100, today, false);
        assert!(store.read(id).fill.iter().any(|s| s.time_ms == today), "today's fill sample is taken");
        assert!(store.snapshot_due(id, today), "today's folder snapshot is due");
    }

    #[test]
    fn a_drive_seen_for_the_first_time_has_an_empty_history_and_a_past() {
        let dir = tempfile::tempdir().unwrap();
        let state = open(dir.path());
        let id = crate::monitor::register_volume(&state, &volume());
        state.replace_index(id, synth_index(10, 1));
        assert_eq!(state.history_get(id, 0, "", true, &[]), DriveHistory::default());
        assert!(state.history_past(id, "", true, &[]).months.len() < 10_000);
        assert!(!dir.path().join("history").exists(), "reading writes nothing");
    }
}
