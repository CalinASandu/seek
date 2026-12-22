//! Smart suggestions: what can go, from Seek's index (never a walk of the disk). Clutter that
//! builds up by itself (the catalog), folders that look like caches, and big downloads and files
//! the user may have forgotten. Games are in `games`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use seek_core::suggest::FoundEntry;

use crate::catalog::{self, KnownFolders};
use crate::confidence::{score, Evidence};
use crate::model::{LeftoverRow, Why};
use crate::paths::{canon, is_inside};
use crate::protect::{lock_for, Places};

const DAY_MS: i64 = 86_400_000;
/// A folder that looks like a cache is suggested from this size.
pub const DETECTED_MIN: u64 = 200 * 1024 * 1024;
/// Folder names that look like a cache (any case).
pub const CACHE_NAMES: &[&str] = &["cache", "caches", "temp", "tmp", "logs", "crashes", "crashpad", "gpucache", "code cache"];
/// Downloads: installers, disk images and archives of this size, not changed in this many days.
pub const DOWNLOAD_MIN: u64 = 50 * 1024 * 1024;
pub const DOWNLOAD_DAYS: i64 = 60;
pub const INSTALLER_EXTS: &[&str] = &["exe", "msi", "msix", "msixbundle", "iso", "img"];
pub const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "tar", "gz"];
/// Big untouched files: this size, not changed in this many days, not opened in this many.
pub const BIG_MIN: u64 = 1024 * 1024 * 1024;
pub const BIG_UNCHANGED_DAYS: i64 = 365;
pub const BIG_UNOPENED_DAYS: i64 = 180;
/// How many files a forgotten list asks the index for.
const LIMIT: usize = 200;

/// Seek's index, through the service. Tests use a fake.
pub trait SuggestIndex: Sync {
    /// The entries directly inside each folder; `None` where the index doesn't have it.
    fn children(&self, folders: &[PathBuf]) -> Vec<Option<Vec<FoundEntry>>>;
    fn folders_named(&self, under: &[PathBuf], names: &[&str], min_size: u64) -> Vec<FoundEntry>;
    fn old_files(&self, under: &[PathBuf], exts: &[&str], min_size: u64, changed_before_ms: i64, limit: usize) -> Vec<FoundEntry>;
}

/// One catalog kind and what of it can go now.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KindRow {
    pub kind: String,
    pub name: String,
    pub about: String,
    pub size: u64,
    pub items: Vec<FoundEntry>,
    pub needs_admin: bool,
    pub auto_allowed: bool,
}

/// The folders of every catalog kind that exist in the index, by kind.
pub fn kind_folders(known: &KnownFolders, index: &dyn SuggestIndex) -> Vec<(&'static catalog::Kind, Vec<PathBuf>)> {
    let list_dirs = |p: &Path| -> Vec<PathBuf> {
        index.children(&[p.to_path_buf()]).into_iter().flatten().flatten().filter(|e| e.is_dir).map(|e| PathBuf::from(e.path)).collect()
    };
    catalog::KINDS.iter().map(|k| (k, catalog::resolve(k, known, &list_dirs))).collect()
}

/// Every catalog kind with something to free: the entries directly inside its folders with
/// nothing changed within its window. A kind with nothing is left out.
pub fn creep(known: &KnownFolders, index: &dyn SuggestIndex, now_ms: i64) -> Vec<KindRow> {
    kind_folders(known, index)
        .into_iter()
        .filter_map(|(k, folders)| {
            let cut = now_ms - i64::from(k.older_than_days) * DAY_MS;
            let items: Vec<FoundEntry> = index
                .children(&folders)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| k.older_than_days == 0 || e.newest_ms < cut)
                .collect();
            let size = items.iter().map(|e| e.size).sum::<u64>();
            (size > 0).then(|| KindRow {
                kind: k.id.into(),
                name: k.name.into(),
                about: k.about.into(),
                size,
                items,
                needs_admin: k.needs_admin,
                auto_allowed: k.auto_allowed,
            })
        })
        .collect()
}

fn row(e: &FoundEntry, ev: &[Evidence]) -> LeftoverRow {
    let (_, level, reasons) = score(ev);
    let p = Path::new(&e.path);
    LeftoverRow {
        id: 0,
        path: e.path.clone(),
        parent: p.parent().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(),
        size: e.size,
        modified: e.newest_ms,
        needs_admin: false,
        level,
        reasons,
        contents: Vec::new(),
    }
}

/// Removable by hand at all: not locked for `why` (system, other users, Program Files and the
/// like), and never a file right at a drive root (`pagefile.sys`, `hiberfil.sys`).
fn allowed(places: &Places, path: &str, why: Why) -> bool {
    let c = canon(Path::new(path));
    let at_root = c.matches('\\').count() <= 1;
    !at_root && !places.in_sync_folder(&c) && lock_for(places, &c, why, &[]).is_none()
}

/// Folders below `under` that look like caches and no catalog kind covers, largest first.
pub fn detected(places: &Places, under: &[PathBuf], covered: &[PathBuf], index: &dyn SuggestIndex, now_ms: i64) -> Vec<LeftoverRow> {
    let covered: Vec<String> = covered.iter().map(|p| canon(p)).collect();
    let mut rows: Vec<LeftoverRow> = index
        .folders_named(under, CACHE_NAMES, DETECTED_MIN)
        .iter()
        .filter(|e| {
            let c = canon(Path::new(&e.path));
            !covered.iter().any(|k| is_inside(&c, k) || is_inside(k, &c))
        })
        .filter(|e| allowed(places, &e.path, Why::Clutter))
        .map(|e| {
            let mut ev = vec![Evidence::CacheName];
            if e.newest_ms < now_ms - 365 * DAY_MS {
                ev.push(Evidence::Stale);
            } else if e.newest_ms < now_ms - 30 * DAY_MS {
                ev.push(Evidence::Untouched30);
            } else {
                ev.push(Evidence::RecentlyChanged);
            }
            row(e, &ev)
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.size));
    rows
}

fn ext_of(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Installers, disk images and archives in Downloads, at least `DOWNLOAD_MIN` and not changed in
/// `DOWNLOAD_DAYS`, largest first.
pub fn downloads(places: &Places, downloads: &Path, index: &dyn SuggestIndex, now_ms: i64) -> Vec<LeftoverRow> {
    let exts: Vec<&str> = INSTALLER_EXTS.iter().chain(ARCHIVE_EXTS).copied().collect();
    index
        .old_files(&[downloads.to_path_buf()], &exts, DOWNLOAD_MIN, now_ms - DOWNLOAD_DAYS * DAY_MS, LIMIT)
        .iter()
        .filter(|e| allowed(places, &e.path, Why::Forgotten))
        .map(|e| {
            let kind = if INSTALLER_EXTS.contains(&ext_of(&e.path).as_str()) { Evidence::Installer } else { Evidence::Archive };
            let age = if e.newest_ms < now_ms - 365 * DAY_MS { Evidence::OldFile } else { Evidence::Untouched60 };
            row(e, &[kind, age])
        })
        .collect()
}

/// Files of at least `BIG_MIN` below `roots`, not changed in `BIG_UNCHANGED_DAYS` and not opened
/// in `BIG_UNOPENED_DAYS` (`last_open` reads the disk, for these few only; `None` = unknown,
/// which keeps the file). Never in system or program folders, AppData, or `skip` (Downloads,
/// listed on its own, and game libraries).
pub fn big_untouched(
    places: &Places,
    roots: &[PathBuf],
    skip: &[PathBuf],
    index: &dyn SuggestIndex,
    last_open: &dyn Fn(&Path) -> Option<i64>,
    now_ms: i64,
) -> Vec<LeftoverRow> {
    let skip: Vec<String> = skip.iter().map(|p| canon(p)).collect();
    index
        .old_files(roots, &[], BIG_MIN, now_ms - BIG_UNCHANGED_DAYS * DAY_MS, LIMIT)
        .iter()
        .filter(|e| allowed(places, &e.path, Why::Forgotten))
        .filter(|e| {
            let c = canon(Path::new(&e.path));
            !skip.iter().any(|s| is_inside(&c, s)) && !places.in_usual_program_folders(&c)
        })
        .filter_map(|e| {
            let opened = last_open(Path::new(&e.path))?;
            (opened < now_ms - BIG_UNOPENED_DAYS * DAY_MS).then(|| row(e, &[Evidence::OldFile, Evidence::NotOpened]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Level;
    use std::collections::HashMap;

    const NOW: i64 = 1_800_000_000_000;

    fn days_ago(d: i64) -> i64 {
        NOW - d * DAY_MS
    }

    fn file(path: &str, size: u64, newest_ms: i64) -> FoundEntry {
        FoundEntry { path: path.into(), is_dir: false, size, files: 1, newest_ms }
    }

    fn dir(path: &str, size: u64, newest_ms: i64) -> FoundEntry {
        FoundEntry { path: path.into(), is_dir: true, size, files: 3, newest_ms }
    }

    #[derive(Default)]
    struct FakeIndex {
        children: HashMap<String, Vec<FoundEntry>>,
        named: Vec<FoundEntry>,
        files: Vec<FoundEntry>,
    }

    impl SuggestIndex for FakeIndex {
        fn children(&self, folders: &[PathBuf]) -> Vec<Option<Vec<FoundEntry>>> {
            folders.iter().map(|f| self.children.get(&f.to_string_lossy().to_string()).cloned()).collect()
        }
        fn folders_named(&self, _under: &[PathBuf], _names: &[&str], min_size: u64) -> Vec<FoundEntry> {
            self.named.iter().filter(|e| e.size >= min_size).cloned().collect()
        }
        fn old_files(&self, under: &[PathBuf], exts: &[&str], min_size: u64, before: i64, limit: usize) -> Vec<FoundEntry> {
            let mut v: Vec<FoundEntry> = self
                .files
                .iter()
                .filter(|e| under.iter().any(|u| e.path.starts_with(&*u.to_string_lossy())))
                .filter(|e| exts.is_empty() || exts.contains(&ext_of(&e.path).as_str()))
                .filter(|e| e.size >= min_size && e.newest_ms < before)
                .cloned()
                .collect();
            v.sort_by_key(|e| std::cmp::Reverse(e.size));
            v.truncate(limit);
            v
        }
    }

    fn known() -> KnownFolders {
        KnownFolders {
            temp: r"C:\Users\me\AppData\Local\Temp".into(),
            local: r"C:\Users\me\AppData\Local".into(),
            roaming: r"C:\Users\me\AppData\Roaming".into(),
            windows: r"C:\Windows".into(),
            program_data: r"C:\ProgramData".into(),
            profile: r"C:\Users\me".into(),
        }
    }

    #[test]
    fn nothing_in_a_cloud_sync_folder_is_suggested() {
        // Removing a synced file removes it from the cloud too.
        let p = places();
        for synced in [
            r"C:\Users\me\OneDrive\Videos\old.mov",
            r"C:\Users\me\OneDrive - Contoso\x.iso",
            r"C:\Users\me\My Drive\BJJ\03 Offense.mp4",
            r"C:\Users\me\Google Drive\cache",
            r"C:\Users\me\Dropbox\logs",
            r"C:\Users\me\iCloudDrive\a.zip",
        ] {
            assert!(!allowed(&p, synced, Why::Forgotten) && !allowed(&p, synced, Why::Clutter), "{synced}");
        }
        assert!(allowed(&p, r"C:\Users\me\Videos\old.mov", Why::Forgotten), "an ordinary folder still is");
    }

    fn places() -> Places {
        Places::for_tests(
            r"C:\Windows",
            &[r"C:\Program Files", r"C:\Program Files (x86)"],
            r"C:\Users",
            r"C:\Users\me",
            r"C:\ProgramData",
            &[r"C:\Users\me\AppData\Local", r"C:\Users\me\AppData\Roaming"],
        )
    }

    fn with_children(pairs: &[(&str, Vec<FoundEntry>)]) -> FakeIndex {
        FakeIndex { children: pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(), ..FakeIndex::default() }
    }

    #[test]
    fn creep_lists_only_entries_older_than_the_window() {
        let ix = with_children(&[(
            r"C:\Users\me\AppData\Local\Temp",
            vec![file(r"C:\Users\me\AppData\Local\Temp\old.tmp", 100, days_ago(8)), file(r"C:\Users\me\AppData\Local\Temp\new.tmp", 900, days_ago(6)), dir(r"C:\Users\me\AppData\Local\Temp\setup", 50, days_ago(30))],
        )]);
        let rows = creep(&known(), &ix, NOW);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "temp");
        assert_eq!(rows[0].size, 150);
        assert!(rows[0].items.iter().all(|e| !e.path.ends_with("new.tmp")));
    }

    #[test]
    fn creep_leaves_out_empty_kinds_and_takes_everything_for_caches() {
        let ud = r"C:\Users\me\AppData\Local\Google\Chrome\User Data";
        let ix = with_children(&[
            (ud, vec![dir(&format!(r"{ud}\Default"), 0, NOW)]),
            (&format!(r"{ud}\Default\Cache"), vec![dir(&format!(r"{ud}\Default\Cache\Cache_Data"), 5000, NOW)]),
            (r"C:\Users\me\AppData\Local\CrashDumps", vec![]),
        ]);
        let rows = creep(&known(), &ix, NOW);
        let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["browser-caches"], "a cache changed today still counts; empty kinds are left out");
        assert_eq!(rows[0].size, 5000);
        assert!(rows[0].auto_allowed && !rows[0].needs_admin);
    }

    #[test]
    fn detected_skips_catalog_folders_small_ones_and_system_folders() {
        let ix = FakeIndex {
            named: vec![
                dir(r"C:\Users\me\AppData\Roaming\SomeApp\Cache", 300 << 20, days_ago(400)),
                dir(r"C:\Users\me\AppData\Roaming\discord\Cache", 900 << 20, NOW),
                dir(r"C:\Users\me\AppData\Roaming\Other\logs", 100 << 20, NOW),
                dir(r"C:\Windows\Logs", 900 << 20, NOW),
                dir(r"C:\Users\me\AppData\Local\Busy\cache", 250 << 20, days_ago(2)),
            ],
            ..FakeIndex::default()
        };
        let covered = vec![PathBuf::from(r"C:\Users\me\AppData\Roaming\discord\Cache")];
        let rows = detected(&places(), &[], &covered, &ix, NOW);
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, [r"C:\Users\me\AppData\Roaming\SomeApp\Cache", r"C:\Users\me\AppData\Local\Busy\cache"]);
        assert_eq!(rows[0].level, Level::VeryLikely, "old and named like a cache");
        assert_eq!(rows[1].level, Level::NotSure, "changed this week: an app is using it");
    }

    #[test]
    fn downloads_at_the_60_day_and_50_mb_edges() {
        let dl = PathBuf::from(r"C:\Users\me\Downloads");
        let ix = FakeIndex {
            files: vec![
                file(r"C:\Users\me\Downloads\setup.exe", DOWNLOAD_MIN, days_ago(61)),
                file(r"C:\Users\me\Downloads\small.exe", DOWNLOAD_MIN - 1, days_ago(400)),
                file(r"C:\Users\me\Downloads\fresh.zip", 900 << 20, days_ago(59)),
                file(r"C:\Users\me\Downloads\photos.zip", 700 << 20, days_ago(400)),
                file(r"C:\Users\me\Downloads\movie.mkv", 900 << 20, days_ago(400)),
            ],
            ..FakeIndex::default()
        };
        let rows = downloads(&places(), &dl, &ix, NOW);
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, [r"C:\Users\me\Downloads\photos.zip", r"C:\Users\me\Downloads\setup.exe"]);
        assert!(rows[1].reasons.iter().any(|r| r.text.contains("installer")));
    }

    #[test]
    fn big_untouched_leaves_out_recently_opened_program_and_root_files() {
        let ix = FakeIndex {
            files: vec![
                file(r"D:\Old\backup.vhdx", BIG_MIN, days_ago(500)),
                file(r"D:\Old\opened.mkv", BIG_MIN, days_ago(500)),
                file(r"D:\Old\unknown.bin", BIG_MIN, days_ago(500)),
                file(r"D:\pagefile.sys", BIG_MIN * 4, days_ago(500)),
                file(r"C:\Users\me\AppData\Local\Big\data.pak", BIG_MIN, days_ago(500)),
                file(r"C:\Program Files\Game\data.pak", BIG_MIN, days_ago(500)),
                file(r"D:\SteamLibrary\steamapps\common\G\a.pak", BIG_MIN, days_ago(500)),
            ],
            ..FakeIndex::default()
        };
        let last_open = |p: &Path| match p.file_name().unwrap().to_str().unwrap() {
            "opened.mkv" => Some(days_ago(10)),
            "unknown.bin" => None,
            _ => Some(days_ago(400)),
        };
        let roots = [PathBuf::from(r"D:\"), PathBuf::from(r"C:\")];
        let rows = big_untouched(&places(), &roots, &[PathBuf::from(r"D:\SteamLibrary")], &ix, &last_open, NOW);
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, [r"D:\Old\backup.vhdx"]);
    }
}
