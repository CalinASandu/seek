//! Smart suggestions in the app: the list the Suggestions tab shows, auto-clean's settings, and the
//! loop that runs auto-clean in the background.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use seek_clean::autoclean::{self, AutoSettings};
use seek_clean::catalog::{self, KnownFolders};
use seek_clean::facts;
use seek_clean::games::{self, Game};
use seek_clean::history::{now_ms, History};
use seek_clean::model::{Candidate, LeftoverRow, Lock, Why};
use seek_clean::suggest::{self, FoundEntry, KindRow, SuggestIndex};
use seek_ipc::{Request, Response};
use serde::Serialize;
use tauri::State;

use crate::cleanup::{fetch_context, next_row_id, CleanState, Core, Listing, ServiceIndex};
use crate::pipe::ServiceLink;
use crate::{settings, shell};

fn strings(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

fn found(r: Result<Response, String>) -> Vec<FoundEntry> {
    match r {
        Ok(Response::SuggestFound { found }) => found,
        other => {
            tracing::warn!("suggestions not available from the service: {other:?}");
            Vec::new()
        }
    }
}

/// The index through the service, from a thread that may block. A service that can't answer knows nothing.
impl SuggestIndex for ServiceIndex {
    fn children(&self, folders: &[PathBuf]) -> Vec<Option<Vec<FoundEntry>>> {
        match tauri::async_runtime::block_on(self.0.request(Request::SuggestChildren { paths: strings(folders) })) {
            Ok(Response::SuggestChildren { children }) if children.len() == folders.len() => children,
            other => {
                tracing::warn!("folder contents not available from the service: {other:?}");
                vec![None; folders.len()]
            }
        }
    }

    fn folders_named(&self, under: &[PathBuf], names: &[&str], min_size: u64) -> Vec<FoundEntry> {
        let names = names.iter().map(|n| n.to_string()).collect();
        found(tauri::async_runtime::block_on(self.0.request(Request::SuggestFolders { under: strings(under), names, min_size })))
    }

    fn old_files(&self, under: &[PathBuf], exts: &[&str], min_size: u64, changed_before_ms: i64, limit: usize) -> Vec<FoundEntry> {
        let exts = exts.iter().map(|e| e.to_string()).collect();
        let req = Request::SuggestFiles { under: strings(under), exts, min_size, changed_before_ms, limit: limit as u32 };
        found(tauri::async_runtime::block_on(self.0.request(req)))
    }
}

/// One catalog kind, with an id for each of its items (in the same order) for a review.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindOut {
    #[serde(flatten)]
    pub row: KindRow,
    pub ids: Vec<u32>,
}

/// One of Windows' own deep cleanups: shown, never run by Seek.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Extra {
    pub name: &'static str,
    pub about: &'static str,
    pub size: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestions {
    pub creep: Vec<KindOut>,
    pub detected: Vec<LeftoverRow>,
    pub forgotten: Vec<LeftoverRow>,
    pub games: Vec<Game>,
    pub windows_extras: Vec<Extra>,
}

fn item(e: &FoundEntry, why: Why) -> Candidate {
    Candidate::Item { path: PathBuf::from(&e.path), why, is_dir: e.is_dir, size: e.size, files: e.files, level: None, reasons: Vec::new() }
}

/// Gives every row an id and keeps the candidate it stands for.
pub fn listing_of(creep: &[KindRow], detected: &mut [LeftoverRow], forgotten: &mut [LeftoverRow]) -> (Vec<KindOut>, Listing) {
    let mut listing = Listing::new();
    let kinds = creep
        .iter()
        .map(|k| {
            let ids = k.items.iter().map(|e| {
                let id = next_row_id();
                listing.insert(id, item(e, Why::Clutter));
                id
            });
            KindOut { ids: ids.collect(), row: k.clone() }
        })
        .collect();
    for (rows, why, is_dir) in [(detected, Why::Clutter, true), (forgotten, Why::Forgotten, false)] {
        for r in rows.iter_mut() {
            r.id = next_row_id();
            let (size, files) = (r.size, 0);
            let c = Candidate::Item { path: PathBuf::from(&r.path), why, is_dir, size, files, level: Some(r.level), reasons: r.reasons.clone() };
            listing.insert(r.id, c);
        }
    }
    (kinds, listing)
}

/// The folders directly on each drive: where big forgotten files are looked for.
fn drive_folders(mounts: &[String]) -> Vec<PathBuf> {
    mounts
        .iter()
        .flat_map(|m| std::fs::read_dir(m).into_iter().flatten().flatten())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !e.file_name().to_string_lossy().starts_with('$'))
        .map(|e| e.path())
        .collect()
}

fn system_drive() -> PathBuf {
    let drive = std::env::var("SystemDrive").ok().filter(|d| d.len() == 2 && d.ends_with(':')).unwrap_or_else(|| "C:".into());
    PathBuf::from(format!("{drive}\\"))
}

fn windows_extras(index: &dyn SuggestIndex) -> Vec<Extra> {
    let sys = system_drive();
    let mut out = Vec::new();
    let old = sys.join("Windows.old");
    if old.is_dir() {
        let size = index.children(std::slice::from_ref(&old)).remove(0).map(|k| k.iter().map(|e| e.size).sum());
        out.push(Extra { name: "Previous Windows installation", about: "Kept after a Windows update so you can go back.", size });
    }
    if let Ok(m) = std::fs::metadata(sys.join("hiberfil.sys")) {
        out.push(Extra { name: "Hibernation file", about: "Lets the PC hibernate. Turning hibernation off removes it.", size: Some(m.len()) });
    }
    out.push(Extra { name: "Windows update leftovers", about: "Old copies of system files Windows keeps after updates.", size: None });
    out.push(Extra { name: "Restore points", about: "Snapshots Windows takes before big changes.", size: None });
    out
}

fn build(core: &Core, index: &dyn SuggestIndex, mounts: &[String], now: i64) -> Result<(Suggestions, Listing), String> {
    let known = KnownFolders::from_system()?;
    let creep = suggest::creep(&known, index, now);
    let covered: Vec<PathBuf> = suggest::kind_folders(&known, index).into_iter().flat_map(|(_, f)| f).collect();
    let mut detected = suggest::detected(&core.places, std::slice::from_ref(&known.profile), &covered, index, now);
    let downloads = catalog::downloads_folder();
    let mut forgotten = downloads.as_deref().map(|d| suggest::downloads(&core.places, d, index, now)).unwrap_or_default();
    let steam = facts::steam_root();
    let libraries = steam.as_deref().map(games::steam_libraries).unwrap_or_default();
    let skip: Vec<PathBuf> = downloads.into_iter().chain(libraries).collect();
    forgotten.extend(suggest::big_untouched(&core.places, &drive_folders(mounts), &skip, index, &facts::last_opened, now));
    let games = match (&steam, seek_clean::apps::try_list_plain()) {
        (Some(root), Ok(apps)) => games::forgotten_games(games::steam_games(root), &apps, now),
        _ => Vec::new(),
    };
    let (creep, listing) = listing_of(&creep, &mut detected, &mut forgotten);
    Ok((Suggestions { creep, detected, forgotten, games, windows_extras: windows_extras(index) }, listing))
}

/// The drives suggestions look at: this PC's own disks, as drive letters. Not network drives, not
/// removable ones, and not a cloud drive that shows up as a disk (Google Drive for desktop's `G:`
/// is FAT32): only NTFS and ReFS, what Windows itself installs on.
pub fn suggestion_mounts(devices: &[seek_core::Device], this_host: seek_core::HostId) -> Vec<String> {
    devices
        .iter()
        .filter(|d| d.indexed_by_host == this_host && d.kind == seek_core::DeviceKind::Fixed)
        .filter(|d| matches!(d.filesystem.to_ascii_uppercase().as_str(), "NTFS" | "REFS"))
        .filter(|d| d.last_mount_point.len() == 3 && d.last_mount_point.ends_with(":\\"))
        .map(|d| d.last_mount_point.clone())
        .collect()
}

/// Everything Seek suggests freeing now. Reads the index through the service, never walks a drive.
#[tauri::command]
pub async fn clean_suggestions(clean: State<'_, Arc<CleanState>>, link: State<'_, Arc<ServiceLink>>) -> Result<Suggestions, String> {
    let core = clean.core()?;
    let ctx = fetch_context(&link).await?;
    let mounts = suggestion_mounts(&ctx.devices, ctx.this_host);
    let (state, link) = ((*clean).clone(), (*link).clone());
    tauri::async_runtime::spawn_blocking(move || {
        let (s, listing) = build(&core, &ServiceIndex(link), &mounts, now_ms())?;
        *state.suggested.lock().unwrap_or_else(|e| e.into_inner()) = listing;
        Ok(s)
    })
    .await
    .map_err(|e| format!("Looking for suggestions stopped unexpectedly: {e}"))?
}

/// A kind auto-clean may take, for the Settings list.
#[derive(Serialize)]
pub struct Choice {
    pub id: &'static str,
    pub name: &'static str,
}

/// The saved settings and every kind the user may switch on.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoState {
    #[serde(flatten)]
    pub settings: AutoSettings,
    pub choices: Vec<Choice>,
}

fn state_of(settings: AutoSettings) -> AutoState {
    let choices = catalog::KINDS.iter().filter(|k| k.auto_allowed).map(|k| Choice { id: k.id, name: k.name }).collect();
    AutoState { settings, choices }
}

#[tauri::command]
pub fn autoclean_get() -> AutoState {
    state_of(settings::load().auto_clean.cleaned())
}

/// The user's choice: only kinds the catalog lets auto-clean take are kept.
pub fn chosen(old: &AutoSettings, kinds: Vec<String>, empty_after_days: u32) -> AutoSettings {
    AutoSettings { kinds, empty_after_days, ..old.clone() }.cleaned()
}

#[tauri::command]
pub fn autoclean_set(kinds: Vec<String>, empty_after_days: u32) -> Result<AutoState, String> {
    settings::change(|s| s.auto_clean = chosen(&s.auto_clean, kinds, empty_after_days)).map(|s| state_of(s.auto_clean))
}

#[tauri::command]
pub async fn open_storage_settings() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(shell::open_storage_settings)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| "Windows couldn't open Storage settings.".to_string())
}

// ---- the loop ----------------------------------------------------------------------------------

const CHECK_EVERY: Duration = Duration::from_secs(10 * 60);

/// Idle and on power: the only time auto-clean works.
fn quiet() -> bool {
    let (battery, pct) = facts::on_battery();
    autoclean::can_run(facts::idle_ms(), battery, pct)
}

/// Starts the loop on a thread of its own: every 10 minutes it asks whether a run is due.
pub fn start(clean: Arc<CleanState>, link: Arc<ServiceLink>) {
    let spawned = std::thread::Builder::new().name("auto-clean".into()).spawn(move || loop {
        std::thread::sleep(CHECK_EVERY);
        if let Err(e) = tick(&clean, &link) {
            tracing::warn!("auto-clean didn't run: {e}");
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("auto-clean couldn't start: {e}");
    }
}

fn tick(clean: &CleanState, link: &Arc<ServiceLink>) -> Result<(), String> {
    let s = settings::load().auto_clean.cleaned();
    let now = now_ms();
    let free = facts::free_ratio(&system_drive().to_string_lossy()).unwrap_or(1.0);
    if !quiet() {
        return Ok(());
    }
    let _background = facts::BackgroundMode::enter();
    if autoclean::due(&s, now, free) {
        run_due(clean, link, &s, now, free)?;
    }
    // Its own items wait N days in the bin whether or not a run is due, and with every kind off too.
    empty_old(&History::open_default(), now_ms(), s.empty_after_days, &quiet)
}

/// One run over the switched-on kinds.
fn run_due(clean: &CleanState, link: &Arc<ServiceLink>, s: &AutoSettings, now: i64, free: f64) -> Result<(), String> {
    let core = clean.core()?;
    let protected = settings::protected_paths_strict()?;
    let rows = suggest::creep(&KnownFolders::from_system()?, &ServiceIndex(link.clone()), now);
    let run = format!("auto-{now}");
    let stopped = run_kinds(s, &autoclean::run_items(&rows, s), &mut |c| {
        let prepared = core.engine.prepare(c, &protected);
        // A kind whose items won't fit in the bin is skipped this run; an item that needs admin never goes.
        if prepared.items.iter().any(|i| i.lock == Some(Lock::BinFull)) {
            return Ok(());
        }
        let ids: Vec<u32> = prepared.items.iter().filter(|i| i.lock.is_none() && !i.needs_admin).map(|i| i.id).collect();
        if !ids.is_empty() {
            clean.commit(&core, &prepared.token, &ids, &protected, Some(&run))?;
        }
        Ok(())
    }, &quiet)?;
    settings::change(|x| autoclean::finish(&mut x.auto_clean, now_ms(), free, stopped)).map(drop)
}

/// Runs each switched-on kind's items through `remove`, one kind at a time, stopping as soon as
/// `quiet` says the user is back. True when it stopped early.
pub fn run_kinds(
    s: &AutoSettings,
    items: &[(String, FoundEntry)],
    remove: &mut dyn FnMut(Vec<Candidate>) -> Result<(), String>,
    quiet: &dyn Fn() -> bool,
) -> Result<bool, String> {
    for kind in &s.kinds {
        let batch: Vec<Candidate> = items.iter().filter(|(k, _)| k == kind).map(|(_, e)| item(e, Why::Clutter)).collect();
        if batch.is_empty() {
            continue;
        }
        if !quiet() {
            return Ok(true);
        }
        remove(batch)?;
    }
    Ok(false)
}

/// Empties auto-clean's own Recycle Bin items older than `days`, and records them as deleted.
fn empty_old(history: &History, now: i64, days: u32, quiet: &dyn Fn() -> bool) -> Result<(), String> {
    let entries = history.try_list()?;
    let mut done = Vec::new();
    for e in autoclean::to_empty(&entries, now, days) {
        if !quiet() {
            break;
        }
        match autoclean::purge(e) {
            Ok(()) => done.push(e.id.clone()),
            Err(why) => tracing::info!("auto-clean left {} in the Recycle Bin: {why}", e.original_path),
        }
    }
    if done.is_empty() {
        Ok(())
    } else {
        history.mark_deleted(&done)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn suggestions_look_only_at_this_pcs_own_disks() {
        use seek_core::{Device, DeviceIdentity, DeviceKind, DeviceState};
        let host = uuid::Uuid::new_v4();
        let dev = |mount: &str, fs: &str, kind: DeviceKind, by: uuid::Uuid| Device {
            id: uuid::Uuid::new_v4(),
            identity: DeviceIdentity::Share { unc: mount.into() },
            display_name: String::new(),
            label: String::new(),
            filesystem: fs.into(),
            kind,
            total_bytes: 0,
            free_bytes: 0,
            last_mount_point: mount.into(),
            indexed_by_host: by,
            first_seen: 0,
            last_seen: 0,
            index_updated_at: 0,
            state: DeviceState::Online,
            entry_count: 0,
            error: None,
        };
        let devices = [
            dev(r"C:\", "NTFS", DeviceKind::Fixed, host),
            dev(r"D:\", "ReFS", DeviceKind::Fixed, host),
            dev(r"G:\", "FAT32", DeviceKind::Fixed, host), // Google Drive for desktop's streamed drive
            dev(r"E:\", "exFAT", DeviceKind::Removable, host),
            dev(r"Z:\", "SMB", DeviceKind::Network, host),
            dev(r"F:\", "NTFS", DeviceKind::Fixed, uuid::Uuid::new_v4()), // another PC's
        ];
        assert_eq!(suggestion_mounts(&devices, host), [r"C:\", r"D:\"]);
    }

    use super::*;

    fn entry(path: &str, is_dir: bool) -> FoundEntry {
        FoundEntry { path: path.into(), is_dir, size: 10, files: 1, newest_ms: 0 }
    }

    #[test]
    fn every_listed_suggestion_resolves_to_its_item() {
        let k = catalog::kind("temp").unwrap();
        let creep = [KindRow {
            kind: "temp".into(),
            name: k.name.into(),
            about: k.about.into(),
            size: 20,
            items: vec![entry(r"C:\T\a", false), entry(r"C:\T\b", true)],
            needs_admin: false,
            auto_allowed: true,
        }];
        let blank = |p: &str| LeftoverRow {
            id: 0,
            path: p.into(),
            parent: String::new(),
            size: 1,
            modified: 0,
            needs_admin: false,
            level: seek_clean::model::Level::Likely,
            reasons: vec![],
            contents: vec![],
        };
        let (mut detected, mut forgotten) = (vec![blank(r"C:\U\cache")], vec![blank(r"C:\U\Downloads\setup.exe")]);
        let (kinds, listing) = listing_of(&creep, &mut detected, &mut forgotten);
        let at = |id: u32| match &listing[&id] {
            Candidate::Item { path, why, is_dir, .. } => (path.to_string_lossy().into_owned(), *why, *is_dir),
            other => panic!("{other:?}"),
        };
        assert_eq!(at(kinds[0].ids[1]), (r"C:\T\b".into(), Why::Clutter, true));
        assert_eq!(at(detected[0].id), (r"C:\U\cache".into(), Why::Clutter, true));
        assert_eq!(at(forgotten[0].id), (r"C:\U\Downloads\setup.exe".into(), Why::Forgotten, false));
    }

    #[test]
    fn a_run_stops_when_the_user_is_back_and_skips_kinds_that_are_off() {
        let s = AutoSettings { kinds: vec!["temp".into(), "browser-caches".into()], ..AutoSettings::default() };
        let items = [("temp".to_string(), entry("a", false)), ("shader-caches".to_string(), entry("b", false)), ("browser-caches".to_string(), entry("c", false))];
        let mut seen = Vec::new();
        let stopped = run_kinds(&s, &items, &mut |b| { seen.push(b.len()); Ok(()) }, &|| true).unwrap();
        assert_eq!((stopped, seen.clone()), (false, vec![1, 1]), "shader-caches is off");
        let asked = std::cell::Cell::new(0);
        seen.clear();
        let stopped = run_kinds(&s, &items, &mut |b| { seen.push(b.len()); Ok(()) }, &|| { asked.set(asked.get() + 1); asked.get() < 2 }).unwrap();
        assert_eq!((stopped, seen), (true, vec![1]), "the user came back before the second kind");
    }

    #[test]
    fn autoclean_set_drops_kinds_auto_clean_may_not_take() {
        let got = chosen(&AutoSettings { last_run_ms: 5, ..AutoSettings::default() }, vec!["temp".into(), "windows-temp".into(), "nope".into()], 0);
        assert_eq!(got.kinds, ["temp"]);
        assert_eq!((got.empty_after_days, got.last_run_ms), (1, 5));
    }
}
