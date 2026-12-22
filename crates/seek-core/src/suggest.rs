//! What Smart suggestions asks of one drive's index: the entries directly inside a folder with
//! their totals, folders found by name, and big old files. No disk access, no Windows APIs.
//! Links and online-only placeholders are never returned and never descended into.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::folder_facts::folder_facts;
use crate::index::DeviceIndex;
use crate::model::ATTR_DIRECTORY;
use crate::space::{ATTR_OFFLINE, ATTR_RECALL_ON_DATA_ACCESS, ATTR_RECALL_ON_OPEN};

const ATTR_REPARSE: u32 = 0x400;
const SKIP_ATTRS: u32 = ATTR_REPARSE | ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS;
const MAX_CHAIN: usize = 4096;

/// One file or folder. For a folder, `size`, `files` and `newest_ms` total everything inside it
/// (`newest_ms` is never older than the folder's own change time); for a file, its own size, 1
/// and its change time.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FoundEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub files: u64,
    pub newest_ms: i64,
}

fn hidden_row(hidden: Option<&[bool]>, r: u32) -> bool {
    hidden.is_some_and(|m| m.get(r as usize).copied().unwrap_or(false))
}

fn skipped(ix: &DeviceIndex, r: u32) -> bool {
    ix.attrs(r) & SKIP_ATTRS != 0
}

/// Entries for `rows`, folders totalled in one pass over the index.
fn entries(ix: &DeviceIndex, mount: &str, hidden: Option<&[bool]>, rows: &[u32]) -> Vec<FoundEntry> {
    let dirs: Vec<u32> = rows.iter().copied().filter(|&r| ix.is_dir(r)).collect();
    let mut facts = folder_facts(ix, hidden, &dirs).into_iter();
    rows.iter()
        .map(|&r| {
            let path = ix.full_path(r, mount);
            if ix.is_dir(r) {
                let f = facts.next().unwrap_or_default();
                FoundEntry { path, is_dir: true, size: f.size, files: f.files, newest_ms: f.newest_modified.max(ix.modified(r)) }
            } else {
                FoundEntry { path, is_dir: false, size: ix.size(r), files: 1, newest_ms: ix.modified(r) }
            }
        })
        .collect()
}

/// The entries directly inside `folder` (a full path), or `None` when the index doesn't have it
/// or it is hidden from the asker.
pub fn children(ix: &DeviceIndex, mount: &str, hidden: Option<&[bool]>, folder: &str) -> Option<Vec<FoundEntry>> {
    let row = ix.find_folders(mount, &[folder])[0].filter(|&r| !hidden_row(hidden, r))?;
    let kids = ix.children_of(&HashSet::from([row])).remove(&row).unwrap_or_default();
    let mut kids: Vec<u32> = kids.into_iter().filter(|&r| !hidden_row(hidden, r) && !skipped(ix, r)).collect();
    kids.sort_by_key(|&r| ix.name_lower(r).to_string());
    Some(entries(ix, mount, hidden, &kids))
}

/// The nearest row in `roots` at or above `row`'s parent, and whether a row named one of
/// `names` sits between them (then `row` is inside another match).
fn under_root(ix: &DeviceIndex, row: u32, roots: &HashSet<u32>, names: &HashSet<String>) -> Option<bool> {
    let mut cur = row;
    let mut inside_match = false;
    for _ in 0..MAX_CHAIN {
        let p = ix.parent(cur)?;
        if (p as usize) >= ix.len() || !ix.is_alive(p) {
            return None;
        }
        if roots.contains(&p) {
            return Some(inside_match);
        }
        inside_match |= names.contains(ix.name_lower(p));
        cur = p;
    }
    None
}

fn roots(ix: &DeviceIndex, mount: &str, hidden: Option<&[bool]>, under: &[&str]) -> HashSet<u32> {
    ix.find_folders(mount, under).into_iter().flatten().filter(|&r| !hidden_row(hidden, r)).collect()
}

/// Folders anywhere below `under` named one of `names` (ignoring case), at least `min_size`.
/// Only the outermost match: a `cache` inside another `cache` is part of it.
pub fn folders_named(ix: &DeviceIndex, mount: &str, hidden: Option<&[bool]>, under: &[&str], names: &[&str], min_size: u64) -> Vec<FoundEntry> {
    let roots = roots(ix, mount, hidden, under);
    let names: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if roots.is_empty() || names.is_empty() {
        return Vec::new();
    }
    let rows: Vec<u32> = (0..ix.len() as u32)
        .filter(|&r| ix.is_alive(r) && ix.is_dir(r) && !skipped(ix, r) && !hidden_row(hidden, r))
        .filter(|&r| names.contains(ix.name_lower(r)))
        .filter(|&r| under_root(ix, r, &roots, &names) == Some(false))
        .collect();
    entries(ix, mount, hidden, &rows).into_iter().filter(|e| e.size >= min_size).collect()
}

/// Files below `under` of at least `min_size`, last changed before `changed_before_ms`, with one
/// of `exts` (no dot, any case; empty = any). Largest first, at most `limit`.
#[allow(clippy::too_many_arguments)]
pub fn old_files(
    ix: &DeviceIndex,
    mount: &str,
    hidden: Option<&[bool]>,
    under: &[&str],
    exts: &[&str],
    min_size: u64,
    changed_before_ms: i64,
    limit: usize,
) -> Vec<FoundEntry> {
    let roots = roots(ix, mount, hidden, under);
    if roots.is_empty() {
        return Vec::new();
    }
    let exts: Vec<String> = exts.iter().map(|e| format!(".{}", e.to_lowercase())).collect();
    let none = HashSet::new();
    let mut rows: Vec<u32> = (0..ix.len() as u32)
        .filter(|&r| ix.is_alive(r) && ix.attrs(r) & ATTR_DIRECTORY == 0 && !skipped(ix, r) && !hidden_row(hidden, r))
        .filter(|&r| ix.size(r) >= min_size && ix.modified(r) < changed_before_ms)
        .filter(|&r| exts.is_empty() || exts.iter().any(|e| ix.name_lower(r).ends_with(e.as_str())))
        .filter(|&r| under_root(ix, r, &roots, &none).is_some())
        .collect();
    rows.sort_by_key(|&r| std::cmp::Reverse(ix.size(r)));
    rows.truncate(limit);
    entries(ix, mount, hidden, &rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RawEntry;

    const M: &str = "C:";

    fn dir(id: u64, parent: u64, name: &str, modified: i64) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size: 0, modified, created: 1, attrs: ATTR_DIRECTORY }
    }

    fn file(id: u64, parent: u64, name: &str, size: u64, modified: i64) -> RawEntry {
        RawEntry { id, parent_id: parent, name: name.into(), size, modified, created: 1, attrs: 0 }
    }

    fn index() -> DeviceIndex {
        DeviceIndex::from_raw(
            0,
            vec![
                dir(1, 0, "Temp", 5),
                file(2, 1, "old.tmp", 100, 10),
                dir(3, 1, "setup", 20),
                file(4, 3, "a.bin", 300, 30),
                file(5, 3, "b.bin", 50, 900),
                RawEntry { id: 6, parent_id: 1, name: "jump".into(), size: 0, modified: 1, created: 1, attrs: ATTR_REPARSE | ATTR_DIRECTORY },
                RawEntry { id: 7, parent_id: 1, name: "online.dat".into(), size: 999, modified: 1, created: 1, attrs: ATTR_RECALL_ON_DATA_ACCESS },
                dir(8, 1, "empty", 700),
                dir(9, 0, "App", 1),
                dir(10, 9, "Cache", 1),
                file(11, 10, "x", 500, 40),
                dir(12, 10, "cache", 1),
                file(13, 12, "y", 500, 40),
                dir(14, 9, "Other", 1),
                dir(15, 14, "CACHE", 1),
                file(16, 15, "z", 10, 40),
                dir(17, 0, "Downloads", 1),
                file(18, 17, "Setup.EXE", 6000, 100),
                file(19, 17, "photo.jpg", 9000, 100),
                file(20, 17, "new.exe", 7000, 5000),
                file(21, 17, "edge.exe", 8000, 1000),
                file(22, 17, "small.exe", 10, 100),
            ],
        )
    }

    #[test]
    fn children_totals_each_entry_and_skips_links() {
        let got = children(&index(), M, None, "C:\\Temp").unwrap();
        let names: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["C:\\Temp\\empty", "C:\\Temp\\old.tmp", "C:\\Temp\\setup"]);
        assert_eq!(got[1], FoundEntry { path: "C:\\Temp\\old.tmp".into(), is_dir: false, size: 100, files: 1, newest_ms: 10 });
        assert_eq!((got[2].size, got[2].files, got[2].newest_ms, got[2].is_dir), (350, 2, 900, true));
        // An empty folder is as new as its own change time, never "older than anything".
        assert_eq!(got[0].newest_ms, 700);
    }

    #[test]
    fn children_of_an_unknown_or_hidden_folder_is_none() {
        let ix = index();
        assert_eq!(children(&ix, M, None, "C:\\Nope"), None);
        let mut mask = vec![false; ix.len()];
        let temp = (0..ix.len() as u32).find(|&r| ix.name(r) == "Temp").unwrap();
        mask[temp as usize] = true;
        assert_eq!(children(&ix, M, Some(&mask), "C:\\Temp"), None);
    }

    #[test]
    fn folders_named_matches_case_insensitive_and_keeps_the_outermost() {
        let got = folders_named(&index(), M, None, &["C:\\App"], &["cache"], 0);
        let paths: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["C:\\App\\Cache", "C:\\App\\Other\\CACHE"]);
        assert_eq!(got[0].size, 1000);
        let big = folders_named(&index(), M, None, &["C:\\App"], &["cache"], 100);
        assert_eq!(big.len(), 1);
        assert!(folders_named(&index(), M, None, &["C:\\Downloads"], &["cache"], 0).is_empty());
    }

    #[test]
    fn old_files_filters_ext_size_age_and_sorts_largest_first() {
        let got = old_files(&index(), M, None, &["C:\\Downloads"], &["exe"], 1000, 2000, 10);
        let paths: Vec<&str> = got.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["C:\\Downloads\\edge.exe", "C:\\Downloads\\Setup.EXE"]);
        let any = old_files(&index(), M, None, &["C:\\Downloads"], &[], 1000, 2000, 1);
        assert_eq!(any[0].path, "C:\\Downloads\\photo.jpg");
        // Online-only placeholders are never offered.
        assert!(old_files(&index(), M, None, &["C:\\Temp"], &[], 0, i64::MAX, 10).iter().all(|e| !e.path.ends_with("online.dat")));
    }

    #[test]
    fn old_files_at_the_age_boundary() {
        // Changed exactly at the cut-off is not old.
        let got = old_files(&index(), M, None, &["C:\\Downloads"], &["exe"], 1000, 1000, 10);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "C:\\Downloads\\Setup.EXE");
    }
}
