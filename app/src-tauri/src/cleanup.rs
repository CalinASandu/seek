//! The Decimator's Duplicates side in the app process: pages the service's same-size files, hands
//! this PC's files to `seek_clean::dupes::scan`, relays what it finds to the window, and runs the
//! review/commit steps of the removal engine.
//!
//! Rules kept here (the engine enforces the rest):
//! - Only drives indexed by this PC reach the scan. Linked-PC rows never become candidates; they
//!   show up only as "same name and size" notes, and a linked file in a request is refused.
//! - Whether a drive is this PC's is decided from the owner host the service reports, never from a path.
//! - If the protected places can't be worked out, nothing runs.
//! - The app holds no index. The service's rows are turned into path lists page by page, and
//!   released once `dupes::scan` has them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use seek_clean::apps::{self, ShellLauncher, UninstallPhase, Uninstalls};
use seek_clean::claims::{self, LiveClaims};
use seek_clean::dupes::{self, ScanEvent, SizeBatch, SizeFile, MIN_DUPLICATE_BYTES};
use seek_clean::elevated::{JobElevator, LaunchError, Launcher};
use seek_clean::engine::Engine;
use seek_clean::facts::{FileFacts, RealFacts, ScanFacts};
use seek_clean::history::{self, History, PutBackResult, ShellBin};
use seek_clean::leftovers;
use seek_clean::model::{AppRow, Candidate, CommitResult, DupCopy, DupGroup, Level, LeftoverRow, Prepared, Reason, Why};
use seek_clean::paths::canon;
use seek_clean::remember::{self, Remembered};
use seek_clean::protect::Places;
use seek_clean::recycle::ShellRecycler;
use seek_core::{Device, DeviceId, DeviceState, HostId, ResultRow};
use seek_ipc::{Request, Response, SizeGroup, StaleFile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, State};

use crate::pipe::ServiceLink;
use crate::{settings, shell};

pub const CLEAN_EVENT_CHANNEL: &str = "seek://clean";

/// Files per page asked of the service (it caps pages itself too).
const PAGE_LIMIT: u32 = 20_000;
/// Once a scan has finished, results are kept this long while the window is hidden.
const HIDDEN_DROP_AFTER: Duration = Duration::from_secs(5 * 60);

type Emit = dyn Fn(Value) + Send + Sync;

// ---- who owns a drive ----------------------------------------------------------------------

/// Who indexed a drive: this PC, or a linked one.
#[derive(Clone, Debug, PartialEq)]
pub struct Owner {
    pub local: bool,
    pub pc_name: String,
}
pub type Owners = HashMap<DeviceId, Owner>;

/// What the service said about its drives and PCs.
pub struct Context {
    pub devices: Vec<Device>,
    pub this_host: HostId,
    pub pc_names: HashMap<HostId, String>,
}

pub fn owners_of(devices: &[Device], this_host: HostId, pc_names: &HashMap<HostId, String>) -> Owners {
    devices
        .iter()
        .map(|d| {
            let local = d.indexed_by_host == this_host;
            let pc_name = if local {
                String::new()
            } else {
                pc_names.get(&d.indexed_by_host).cloned().unwrap_or_else(|| "Another PC".to_string())
            };
            (d.id, Owner { local, pc_name })
        })
        .collect()
}

/// This PC's host id: from the peers answer, or, when that is unavailable (sync off), the one host
/// all the drives share. Several hosts and no answer means it can't be told, so nothing runs.
pub fn this_host_of(peers: Result<HostId, String>, devices: &[Device]) -> Result<HostId, String> {
    if let Ok(host) = peers {
        return Ok(host);
    }
    let hosts: HashSet<HostId> = devices.iter().map(|d| d.indexed_by_host).collect();
    match hosts.len() {
        0 => Ok(HostId::nil()),
        1 => Ok(hosts.into_iter().next().unwrap_or_default()),
        _ => Err("Seek can't tell which drives are on this PC right now, so nothing was scanned.".to_string()),
    }
}

// ---- planning a scan -----------------------------------------------------------------------

pub struct ScanPlan {
    /// This PC's chosen drives that are ready: the only source of what is scanned.
    pub ask_local: Vec<DeviceId>,
    /// Every linked PC's drives, asked about in a second, best-effort pass that only builds the
    /// "other PCs" notes. Empty when there is nothing local to read.
    pub ask_linked: Vec<DeviceId>,
    pub owners: Owners,
    /// Said right away: drives left out because their first scan isn't done, or why nothing runs.
    pub notice: Option<String>,
    /// True when no drive of this PC is left to read.
    pub nothing_local: bool,
}

const LINKED_ONLY: &str = "Duplicates only looks at this PC's drives, so nothing was scanned.";

/// Which drives to ask the service about. Of the drives asked for, only this PC's count; one still
/// on its first scan is left out (its index is partial) and named, and so is one that is offline
/// (its letter may belong to another volume by now). A linked PC's drive that was
/// picked is not scanned and the notice says why.
pub fn plan_scan(requested: &[DeviceId], devices: &[Device], this_host: HostId, pc_names: &HashMap<HostId, String>) -> ScanPlan {
    let owners = owners_of(devices, this_host, pc_names);
    let mut ask_local: Vec<DeviceId> = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    let mut offline: Vec<String> = Vec::new();
    let mut picked_linked = false;
    for id in requested {
        let Some(d) = devices.iter().find(|d| d.id == *id) else { continue };
        if !owners.get(&d.id).is_some_and(|o| o.local) {
            picked_linked = true;
            continue;
        }
        if ask_local.contains(id) {
            continue;
        }
        if d.state == DeviceState::Offline {
            offline.push(d.display_name.clone());
        } else if d.state == DeviceState::Scanning && d.index_updated_at == 0 {
            left_out.push(d.display_name.clone());
        } else {
            ask_local.push(*id);
        }
    }
    let nothing_local = ask_local.is_empty();
    let ask_linked: Vec<DeviceId> = if nothing_local { Vec::new() } else { devices.iter().filter(|d| !owners[&d.id].local).map(|d| d.id).collect() };
    let mut notes = Vec::new();
    if !left_out.is_empty() {
        notes.push(format!("Left out, still being indexed for the first time: {}.", left_out.join(", ")));
    }
    notes.extend(offline.iter().map(|name| format!("{name} is offline, so it wasn't scanned.")));
    if nothing_local && picked_linked && left_out.is_empty() && offline.is_empty() {
        notes.push(LINKED_ONLY.to_string());
    }
    ScanPlan { ask_local, ask_linked, owners, notice: (!notes.is_empty()).then(|| notes.join(" ")), nothing_local }
}

// ---- splitting the service's rows ------------------------------------------------------------

/// A file on a linked PC that has the name and size of a file on this PC. Kept only to be shown.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedRow {
    pub name: String,
    pub size: u64,
    pub pc_name: String,
    pub path: String,
}

#[derive(Default)]
pub struct Split {
    /// This PC's files per size, ready for the scan.
    pub batches: Vec<SizeBatch>,
    pub linked: Vec<LinkedRow>,
}

/// Local rows become scan input; linked rows are never input. A linked row is kept (to be shown)
/// only when a local file of the same size has the same name. A size with fewer than two local
/// files is dropped whole. Rows from drives not in `owners` are ignored.
pub fn split_rows(groups: Vec<SizeGroup>, owners: &Owners) -> Split {
    let mut out = Split::default();
    for g in groups {
        let mut files = Vec::new();
        let mut names = HashSet::new();
        let mut linked = Vec::new();
        for r in g.files {
            if r.is_dir {
                continue;
            }
            match owners.get(&r.device_id) {
                Some(o) if o.local => {
                    names.insert(r.name.to_lowercase());
                    files.push(SizeFile { path: PathBuf::from(r.full_path), device_id: r.device_id.to_string() });
                }
                Some(o) => linked.push((r, o.pc_name.clone())),
                None => {}
            }
        }
        if files.len() < 2 {
            continue;
        }
        let size = g.size;
        out.linked.extend(
            linked
                .into_iter()
                .filter(|(r, _)| names.contains(&r.name.to_lowercase()))
                .map(|(r, pc_name)| LinkedRow { name: r.name, size, pc_name, path: r.full_path }),
        );
        out.batches.push(SizeBatch { size, files });
    }
    out
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherPcMatch {
    pub name: String,
    pub size: u64,
    pub pc_name: String,
    pub path: String,
}

/// The linked-PC files whose name and size match a copy in a confirmed group.
pub fn other_pc_matches(linked: &[LinkedRow], groups: &[DupGroup]) -> Vec<OtherPcMatch> {
    let have: HashSet<(u64, String)> = groups
        .iter()
        .flat_map(|g| {
            g.copies
                .iter()
                .filter_map(move |c| Path::new(&c.path).file_name().map(|n| (g.size, n.to_string_lossy().to_lowercase())))
        })
        .collect();
    let mut out: Vec<OtherPcMatch> = linked
        .iter()
        .filter(|l| have.contains(&(l.size, l.name.to_lowercase())))
        .map(|l| OtherPcMatch { name: l.name.clone(), size: l.size, pc_name: l.pc_name.clone(), path: l.path.clone() })
        .collect();
    out.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.pc_name.cmp(&b.pc_name))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

// ---- paging ----------------------------------------------------------------------------------

#[derive(Default)]
pub struct Gathered {
    pub batches: Vec<SizeBatch>,
    pub linked: Vec<LinkedRow>,
    /// Set when the paging ended on an error: the message names the drive.
    pub notice: Option<String>,
}

pub type Page = Result<(Vec<SizeGroup>, Option<u64>), String>;

/// Fetches pages until the last one, splitting each as it arrives so the rows are released. An
/// error ends the paging with what was gathered so far. Cancel stops it between pages. With
/// `keep_batches` false only the linked-PC notes are kept.
pub async fn gather<F, Fut>(mut fetch: F, owners: &Owners, keep_batches: bool, cancel: &AtomicBool) -> Gathered
where
    F: FnMut(Option<u64>) -> Fut,
    Fut: Future<Output = Page>,
{
    let mut out = Gathered::default();
    let mut cursor: Option<u64> = None;
    while !cancel.load(Ordering::Relaxed) {
        let (groups, next) = match fetch(cursor).await {
            Ok(page) => page,
            Err(message) => {
                out.notice = Some(message);
                break;
            }
        };
        let split = split_rows(groups, owners); // the page's rows end here
        if keep_batches {
            out.batches.extend(split.batches);
        }
        out.linked.extend(split.linked);
        match next {
            None => break,
            // Sizes must keep falling; a service that repeats itself would page for ever.
            Some(n) if cursor.is_some_and(|c| n >= c) => {
                out.notice = Some("The service's pages stopped advancing, so the scan used what it had.".to_string());
                break;
            }
            Some(n) => cursor = Some(n),
        }
    }
    out
}

const OTHER_PCS_LOST: &str = "Files on your other PCs couldn't be compared this time.";

pub struct Collected {
    /// The scan's whole input, from this PC's drives alone.
    pub batches: Vec<SizeBatch>,
    pub linked: Vec<LinkedRow>,
    /// The local pager ended on an error; the message names the user's own drive.
    pub local_notice: Option<String>,
    /// The second pass failed: only the Other PCs section is lost.
    pub linked_notice: Option<String>,
}

/// Two passes. The first pages this PC's drives only and is the sole source of `batches`, so an
/// error in it is about the user's own drive. The second, only if linked drives exist, pages this
/// PC's plus the linked drives (the service's two-or-more rule needs both sides) and keeps only
/// the notes for the Other PCs section; if it fails that section is empty and the scan is untouched.
pub async fn collect<F, Fut>(mut fetch: F, plan: &ScanPlan, cancel: &AtomicBool) -> Collected
where
    F: FnMut(Vec<DeviceId>, Option<u64>) -> Fut,
    Fut: Future<Output = Page>,
{
    let local = gather(|cursor| fetch(plan.ask_local.clone(), cursor), &plan.owners, true, cancel).await;
    let mut out = Collected { batches: local.batches, linked: Vec::new(), local_notice: local.notice, linked_notice: None };
    if plan.ask_linked.is_empty() || cancel.load(Ordering::Relaxed) {
        return out;
    }
    let both: Vec<DeviceId> = plan.ask_local.iter().chain(&plan.ask_linked).copied().collect();
    let second = gather(|cursor| fetch(both.clone(), cursor), &plan.owners, false, cancel).await;
    if second.notice.is_some() {
        out.linked_notice = Some(OTHER_PCS_LOST.to_string());
    } else {
        out.linked = second.linked;
    }
    out
}

// ---- turning a prepare request into candidates -------------------------------------------------

/// The copies the window picked from one group, by id.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DupPick {
    pub group: u32,
    pub copies: Vec<u32>,
}

/// Same shapes as `PrepareRequest` in `app/src/api/types.ts`. Everything is named by id and
/// resolved against what the backend kept (the scan's groups, the lists it made): nothing about a
/// path, a drive, a level or a reason is read from the request.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PrepareRequest {
    Duplicates { scan: u64, groups: Vec<DupPick> },
    /// `app_id` names the app whose uninstall left the rows (`Why::Uninstall` only).
    Folders {
        why: Why,
        ids: Vec<u32>,
        #[serde(default)]
        app_id: Option<String>,
    },
    Stale { ids: Vec<u32> },
    /// Files the user ticked in a day of the Overview, by the ids `day_files` gave them.
    Picked { ids: Vec<u32> },
    /// Items of the last Suggestions list, by the ids `clean_suggestions` gave them.
    Suggestions { ids: Vec<u32> },
}

/// Each group becomes one `Duplicates` of its local copies (locked ones included: they count as
/// survivors). A file on a linked PC, or on a drive nobody knows, becomes `LinkedPc`, which the
/// engine refuses and never counts as a surviving copy.
pub fn candidates_from_copies(groups: Vec<Vec<DupCopy>>, owners: &Owners) -> Vec<Candidate> {
    let mut out = Vec::new();
    for group in groups {
        let (mut copies, mut linked) = (Vec::new(), Vec::new());
        for c in group {
            let local = c.device_id.parse::<DeviceId>().ok().and_then(|id| owners.get(&id)).is_some_and(|o| o.local);
            if local {
                copies.push(PathBuf::from(c.path));
            } else {
                linked.push(c.path);
            }
        }
        if !copies.is_empty() {
            out.push(Candidate::Duplicates { copies });
        }
        out.extend(linked.into_iter().map(|path| Candidate::LinkedPc { path }));
    }
    out
}

// ---- leftovers: the list, and turning their requests into candidates ----------------------------

/// What the Leftovers list says about one of Seek's own stale files. It is a fact the service
/// reported, not a guess, so it is the top level, with the one reason to show.
const STALE_REASON: &str = "No drive Seek knows about uses this file";
const STALE_POINTS: i32 = 5;

pub fn stale_row(f: &StaleFile) -> LeftoverRow {
    let parent = Path::new(&f.path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    LeftoverRow {
        id: 0,
        path: f.path.clone(),
        parent,
        size: f.size,
        modified: f.modified,
        needs_admin: true,
        level: seek_clean::confidence::level(STALE_POINTS),
        reasons: vec![Reason { text: STALE_REASON.to_string(), points: STALE_POINTS }],
        contents: vec![stale_line(&f.path).to_string()],
    }
}

/// What a stale file is, in the place where the window lists what is inside a row.
fn stale_line(path: &str) -> &'static str {
    if path.to_lowercase().ends_with(".log") {
        "Seek's change log for a drive it no longer knows"
    } else {
        "Seek's index for a drive it no longer knows"
    }
}

/// The folder rows with Seek's own stale files added. If the service could not be asked, the
/// folders are still the answer and there are simply no stale rows. Highest level first; within
/// a level the biggest first, as the window lists them.
pub fn merge_leftovers(folders: Vec<LeftoverRow>, stale: Result<Vec<StaleFile>, String>) -> Vec<LeftoverRow> {
    let mut rows = folders;
    match stale {
        Ok(files) => rows.extend(files.iter().map(stale_row)),
        Err(e) => tracing::warn!("stale Seek data not listed, the service could not be asked: {e}"),
    }
    let rank = |l: Level| match l {
        Level::VeryLikely => 0,
        Level::Likely => 1,
        Level::NotSure => 2,
        Level::ProbablyInUse => 3,
    };
    rows.sort_by_key(|r| (rank(r.level), std::cmp::Reverse(r.size)));
    rows
}

/// Facts about folders from Seek's own index, asked of the service in one request. Called from a
/// thread that may block. If the service can't be reached, it knows nothing and the folders are walked.
pub(crate) struct ServiceIndex(pub Arc<ServiceLink>);

pub fn summary_of(f: seek_core::FolderFact) -> leftovers::Summary {
    leftovers::Summary {
        size: f.size,
        files: f.files,
        newest_ms: f.newest_modified,
        subfolders: f.has_subfolders,
        has_files: f.has_files,
        programs: f.has_programs,
        top: f.top_names,
        cloud: f.has_cloud,
    }
}

impl leftovers::IndexFacts for ServiceIndex {
    fn summaries(&self, folders: &[PathBuf]) -> Vec<Option<leftovers::Summary>> {
        let paths: Vec<String> = folders.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        match tauri::async_runtime::block_on(self.0.request(Request::FolderFacts { paths })) {
            Ok(Response::FolderFacts { facts }) if facts.len() == folders.len() => {
                facts.into_iter().map(|f| f.map(summary_of)).collect()
            }
            other => {
                tracing::warn!("folder facts not available, walking the folders: {other:?}");
                vec![None; folders.len()]
            }
        }
    }
}

/// The folders on this PC that nothing claims, scored. Slow when it has to walk (it reads every
/// folder's metadata), so only ever called from a thread of its own. It builds its own claims, so it
/// shares no lock with the removal path.
fn scan_folders(core: &Core, link: Arc<ServiceLink>) -> Vec<LeftoverRow> {
    let claims = LiveClaims::new();
    let installed = claims::read_installed_names();
    leftovers::scan(&core.places, &claims, &installed, &ServiceIndex(link))
}

/// What the last list held: the candidate each row stands for (its kind, path, confidence and
/// reasons), by the row's id.
pub type Listing = HashMap<u32, Candidate>;

/// Row ids are never reused, so a window holding an older list can't name a row of a newer one.
static NEXT_ROW: AtomicU32 = AtomicU32::new(1);

/// A fresh row id, from the same counter as every other list.
pub(crate) fn next_row_id() -> u32 {
    NEXT_ROW.fetch_add(1, Ordering::Relaxed)
}

/// Gives each row its id and keeps what it stands for. `why` is `Leftover` or `Uninstall`. A path
/// the service reports as stale is one of Seek's own files (`StaleFile`, a leftovers list only); what
/// an uninstall left is a folder or a Start Menu shortcut (a `.lnk`). Anything else is a folder, and
/// the engine refuses whatever is not one.
pub fn listing_of(rows: &mut [LeftoverRow], why: Why, stale: &[StaleFile]) -> Listing {
    rows.iter_mut()
        .map(|r| {
            r.id = NEXT_ROW.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(&r.path);
            let (level, reasons) = (Some(r.level), r.reasons.clone());
            let candidate = if why == Why::Leftover && stale.iter().any(|s| same_place(&s.path, &r.path)) {
                Candidate::StaleFile { path }
            } else if why == Why::Uninstall && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                Candidate::Shortcut { path, level, reasons }
            } else {
                Candidate::Folder { path, why, level, reasons }
            };
            (r.id, candidate)
        })
        .collect()
}

fn same_place(a: &str, b: &str) -> bool {
    canon(Path::new(a)) == canon(Path::new(b))
}

const NOT_LISTED: &str = "Seek doesn't have that in the list it last showed, so it can't be removed from here. Look again, then review it.";

/// The candidates of the rows a request names, as the list Seek made for them held them. Leftovers
/// come from the last Leftovers list; an uninstall's from the last list given for that same app, so
/// one app's list can't vouch for another's, and a request that names no app gets nothing. A row
/// that is not in the list is refused.
pub fn resolve_rows(
    why: Why,
    app_id: Option<&str>,
    ids: &[u32],
    leftovers: &Listing,
    uninstalls: &HashMap<String, Listing>,
) -> Result<Vec<Candidate>, String> {
    let listing = match why {
        Why::Uninstall => {
            let app_id = app_id.ok_or("Seek needs to know which app these leftovers came from. Look again, then review them.")?;
            uninstalls.get(app_id).ok_or("Seek hasn't listed what that app left behind. Look again, then review it.")?
        }
        Why::Leftover => leftovers,
        _ => return Err("Seek can only remove folders from the Leftovers list this way.".to_string()),
    };
    ids.iter().map(|id| listing.get(id).cloned().ok_or_else(|| NOT_LISTED.to_string())).collect()
}

/// How many listed files the window can still ask to remove.
const PICKED_KEPT: usize = 2000;

/// The files of the days the window has opened: id -> path. An id from the last few listings still
/// resolves, so a review opened from an older list works. Only files are kept, never a folder.
#[derive(Default)]
pub struct PickedStore {
    next: u32,
    kept: VecDeque<(u32, PathBuf)>,
}

impl PickedStore {
    /// Gives each file row an id and remembers its path; folders get none and are never kept.
    pub fn remember(&mut self, rows: &[ResultRow]) -> Vec<Option<u32>> {
        let ids = rows
            .iter()
            .map(|r| {
                (!r.is_dir).then(|| {
                    self.next += 1;
                    self.kept.push_back((self.next, PathBuf::from(&r.full_path)));
                    self.next
                })
            })
            .collect();
        while self.kept.len() > PICKED_KEPT {
            self.kept.pop_front();
        }
        ids
    }

    pub fn resolve(&self, ids: &[u32]) -> Result<Vec<Candidate>, String> {
        ids.iter()
            .map(|id| match self.kept.iter().find(|(k, _)| k == id) {
                Some((_, path)) => Ok(Candidate::Picked { path: path.clone() }),
                None => Err("Seek hasn't listed that file. Open the day again, then review it.".to_string()),
            })
            .collect()
    }
}

/// One day of an own drive: its busiest folders and its largest new files. Each file gets an id
/// the window can ask to remove by; the path stays here.
#[tauri::command]
pub async fn day_files(clean: Clean<'_>, link: State<'_, Arc<ServiceLink>>, device_id: DeviceId, from_ms: i64, to_ms: i64) -> Result<Value, String> {
    let (folders, files) = match link.request(Request::HistoryDay { device_id, from_ms, to_ms }).await? {
        Response::HistoryDay { folders, files } => (folders, files),
        other => return Err(unexpected(other)),
    };
    let ids = clean.picked.lock().unwrap_or_else(|e| e.into_inner()).remember(&files);
    Ok(day_json(folders, files, ids))
}

/// The day as the window gets it: file rows (camelCase) with their ids; a folder row has no id.
fn day_json(folders: Vec<(String, u64)>, files: Vec<ResultRow>, ids: Vec<Option<u32>>) -> Value {
    let files: Vec<Value> = files
        .iter()
        .zip(ids)
        .filter_map(|(row, id)| {
            let mut v = serde_json::to_value(row).ok()?;
            v.as_object_mut()?.insert("id".into(), json!(id?));
            Some(v)
        })
        .collect();
    json!({ "folders": folders, "files": files })
}

/// Seek's own stale files are asked of the service again. One a drive has since taken over, or that
/// is gone, stays in the review as a plain folder, which the engine locks (it is not one), so
/// nothing drops out of the review unseen.
pub fn still_stale(candidates: Vec<Candidate>, stale: &[StaleFile]) -> Vec<Candidate> {
    candidates
        .into_iter()
        .map(|c| match c {
            Candidate::StaleFile { path } if !stale.iter().any(|s| same_place(&s.path, &path.to_string_lossy())) => Candidate::Folder {
                path,
                why: Why::Leftover,
                level: Some(seek_clean::confidence::level(STALE_POINTS)),
                reasons: vec![Reason { text: STALE_REASON.to_string(), points: STALE_POINTS }],
            },
            c => c,
        })
        .collect()
}

// ---- hidden time -----------------------------------------------------------------------------

/// Results go once the scan is over and five minutes have passed since the later of two things: the
/// window being hidden and the scan finishing (a scan that ends after 40 hidden minutes keeps its
/// results for 5 more). `finished_ago` is `None` when no scan has finished; `hidden_for` is `None`
/// while the window shows, which also resets the clock. Never while a scan runs.
pub fn should_drop_results(scan_running: bool, finished_ago: Option<Duration>, hidden_for: Option<Duration>) -> bool {
    if scan_running {
        return false;
    }
    let Some(hidden) = hidden_for else { return false };
    finished_ago.map_or(hidden, |f| f.min(hidden)) >= HIDDEN_DROP_AFTER
}

// ---- shared scan state -------------------------------------------------------------------------

const SCAN_STOPPED: &str = "The scan stopped early, so these results may be incomplete.";

#[derive(Default)]
struct Inner {
    /// Counts scans. Every call that belongs to one scan carries its number and does nothing for an older one.
    generation: u64,
    running: bool,
    found: Vec<DupGroup>,
    other_pcs: Vec<OtherPcMatch>,
    linked: Vec<LinkedRow>,
    checked: u64,
    total: u64,
    current: Option<String>,
    notice: Option<String>,
    done_sent: bool,
    finished_at: Option<Instant>,
    cancel: Arc<AtomicBool>,
    /// *Scan faster*, for this scan only: a fresh flag with every scan.
    fast: Arc<AtomicBool>,
}

/// What `clean_scan_state` returns; the shape of `DupScanState` in `types.ts`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanState {
    pub running: bool,
    pub found: Vec<DupGroup>,
    pub other_pcs: Vec<OtherPcMatch>,
    pub checked_bytes: u64,
    pub total_bytes: u64,
    pub current: Option<String>,
    pub notice: Option<String>,
    pub fast: bool,
}

#[derive(Default)]
pub struct Shared {
    inner: Mutex<Inner>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Marks a scan as running, with a fresh slate and its cancel flag, before anything else is
    /// asked of the service. One scan at a time. Returns the scan's number.
    pub fn begin(&self) -> Result<(u64, Arc<AtomicBool>), String> {
        let mut i = self.lock();
        if i.running {
            return Err("A scan is already running.".to_string());
        }
        let generation = i.generation + 1;
        *i = Inner { generation, running: true, cancel: Arc::new(AtomicBool::new(false)), ..Inner::default() };
        Ok((generation, i.cancel.clone()))
    }

    /// The scan could not even start (the service did not answer): it stops running, silently,
    /// because the command that started it reports the failure.
    pub fn abort(&self, gen: u64) {
        let mut i = self.lock();
        if i.generation == gen && i.running {
            *i = Inner { generation: gen, done_sent: true, ..Inner::default() };
        }
    }

    pub fn state(&self) -> ScanState {
        let i = self.lock();
        ScanState {
            running: i.running,
            found: i.found.clone(),
            other_pcs: i.other_pcs.clone(),
            checked_bytes: i.checked,
            total_bytes: i.total,
            current: i.current.clone(),
            notice: i.notice.clone(),
            fast: i.fast.load(Ordering::Relaxed),
        }
    }

    /// Turns *Scan faster* on or off for the running scan; the next scan starts with it off.
    pub fn set_fast(&self, on: bool) {
        let i = self.lock();
        if i.running {
            i.fast.store(on, Ordering::Relaxed);
        }
    }

    pub fn cancel(&self) {
        self.lock().cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.lock().running
    }

    /// How long ago the last scan finished.
    pub fn finished_ago(&self) -> Option<Duration> {
        self.lock().finished_at.map(|t| t.elapsed())
    }

    /// Adds a sentence to the scan's notice and tells the window the whole notice at once.
    pub fn add_notice(&self, gen: u64, text: &str, emit: &Emit) {
        let full = {
            let mut i = self.lock();
            if i.generation != gen {
                return;
            }
            let full = match i.notice.take() {
                Some(n) => format!("{n} {text}"),
                None => text.to_string(),
            };
            i.notice = Some(full.clone());
            full
        };
        emit(json!({ "type": "notice", "text": full }));
    }

    /// The linked-PC files to pair with the groups when the scan ends.
    pub fn keep_linked(&self, gen: u64, rows: Vec<LinkedRow>) {
        let mut i = self.lock();
        if i.generation == gen {
            i.linked = rows;
        }
    }

    pub fn on_event(&self, gen: u64, e: ScanEvent, emit: &Emit) {
        let message = {
            let mut i = self.lock();
            if i.generation != gen {
                return;
            }
            match e {
                ScanEvent::Group(mut g) => {
                    g.scan = gen;
                    let m = json!({ "type": "group", "group": g });
                    i.found.push(g);
                    m
                }
                ScanEvent::Progress { checked_bytes, total_bytes, current } => {
                    i.checked = checked_bytes;
                    i.total = total_bytes;
                    i.current = current.clone();
                    json!({ "type": "progress", "checkedBytes": checked_bytes, "totalBytes": total_bytes, "current": current })
                }
            }
        };
        emit(message);
    }

    /// Ends the scan: not running, other-PC notes worked out, `done` sent. Safe to call again, and
    /// a no-op for a scan that is no longer the current one.
    pub fn finish(&self, gen: u64, emit: &Emit) {
        {
            let mut i = self.lock();
            if i.generation != gen || i.done_sent {
                return;
            }
            i.done_sent = true;
            i.running = false;
            i.current = None;
            i.finished_at = Some(Instant::now());
            let linked = std::mem::take(&mut i.linked);
            i.other_pcs = other_pc_matches(&linked, &i.found);
        }
        emit(json!({ "type": "done" }));
    }

    /// The copies a request names, from the groups this scan kept. A request for an older scan, a
    /// group that is gone or a copy that is not in its group is refused.
    pub fn resolve(&self, scan: u64, picks: &[DupPick]) -> Result<Vec<Vec<DupCopy>>, String> {
        const GONE: &str = "Those duplicates are no longer in the scan's results, so they can't be reviewed from here. Scan again.";
        let i = self.lock();
        if i.generation != scan {
            return Err(GONE.to_string());
        }
        picks
            .iter()
            .map(|p| {
                let g = i.found.iter().find(|g| g.id == p.group).ok_or(GONE)?;
                p.copies.iter().map(|id| g.copies.iter().find(|c| c.id == *id).cloned().ok_or_else(|| GONE.to_string())).collect()
            })
            .collect()
    }

    /// Forgets the results. Not while a scan runs. True if there was anything to forget.
    pub fn drop_results(&self) -> bool {
        let mut i = self.lock();
        if i.running {
            return false;
        }
        let had = !i.found.is_empty() || !i.other_pcs.is_empty() || i.notice.is_some() || i.total > 0 || i.checked > 0;
        i.found = Vec::new();
        i.other_pcs = Vec::new();
        i.linked = Vec::new();
        i.checked = 0;
        i.total = 0;
        i.current = None;
        i.notice = None;
        had
    }

    /// Takes moved files out of the results with the rules the window uses: a group with fewer than
    /// two copies left, or with nothing left to free, goes. Figures and the suggested keep are
    /// worked out again as `dupes` does.
    pub fn prune(&self, moved: &[String], downloads_like: &[String]) {
        let gone: HashSet<String> = moved.iter().map(|p| canon(Path::new(p))).collect();
        let is_gone = |p: &str| gone.contains(&canon(Path::new(p)));
        let mut i = self.lock();
        let found = std::mem::take(&mut i.found);
        i.found = found
            .into_iter()
            .filter_map(|g| if g.copies.iter().any(|c| is_gone(&c.path)) { dupes::without_copies(&g, is_gone, downloads_like) } else { Some(g) })
            .collect();
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Runs `body`, then finishes the scan whatever `body` did. A panic is logged, and the scan says
/// its results may be incomplete.
pub fn run_guarded(shared: &Shared, gen: u64, emit: &Emit, body: impl FnOnce() + std::panic::UnwindSafe) {
    if let Err(payload) = std::panic::catch_unwind(body) {
        tracing::error!("the duplicate scan panicked: {}", panic_text(&*payload));
        shared.add_notice(gen, SCAN_STOPPED, emit);
    }
    shared.finish(gen, emit);
}

// ---- managed state -----------------------------------------------------------------------------

/// The engine and everything it needs. Built from the real pieces only: the Recycle Bin recycler
/// and the disk's own facts. There is no other kind outside tests.
pub struct Core {
    pub engine: Engine,
    pub places: Places,
    /// The engine's claims, kept so a listing can make them read again.
    pub claims: Option<Arc<LiveClaims>>,
}

impl Core {
    fn real(places: Places) -> Core {
        let facts: Arc<dyn FileFacts> = Arc::new(RealFacts);
        let claims = Arc::new(LiveClaims::new());
        // Program Files leftovers and Seek's stale data go through one UAC prompt per commit.
        // Every commit is written to Recently removed. Only this engine has a history; the elevated process reports to it.
        // `ShellLaunch` asks Windows for admin, once, to run `seek-app.exe --clean-elevated <pipe name>`.
        let elevator = JobElevator { launcher: Arc::new(ShellLaunch) };
        let engine = Engine::new(places.clone(), Arc::new(ShellRecycler), Some(Arc::new(elevator)), facts, claims.clone())
            .with_history(Arc::new(History::open_default()));
        Core { engine, places, claims: Some(claims) }
    }
}

/// The main window's handle, so the UAC prompt opens in front of it. 0 until the window exists.
static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn set_main_hwnd(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::Relaxed);
}

/// `ShellExecuteExW` with the `runas` verb, then waits for the elevated copy to exit.
struct ShellLaunch;

impl Launcher for ShellLaunch {
    fn launch_and_wait(&self, pipe_name: &str, started: &dyn Fn(u32)) -> Result<u32, LaunchError> {
        use seek_clean::apps::{Exec, ExecError};

        let exe = std::env::current_exe().map_err(|e| LaunchError::Failed(e.to_string()))?;
        let params = format!("--clean-elevated \"{pipe_name}\"");
        let exec = Exec {
            program: &exe.to_string_lossy(),
            args: &params,
            dir: None,
            admin: true,
            visible: false,
            owner: MAIN_HWND.load(Ordering::Relaxed),
        };
        let process = exec
            .run()
            .map_err(|e| match e {
                ExecError::Declined => LaunchError::Declined,
                ExecError::ElevationRequired => LaunchError::Failed("elevation required".into()),
                ExecError::Failed(m) => LaunchError::Failed(m),
            })?
            .ok_or_else(|| LaunchError::Failed("Windows did not give a process to wait for".into()))?;
        // The pipe serves this process and no other.
        started(process.id());
        // No timeout: the prompt can stay open as long as the user likes. An unknown exit code is
        // read as "something went wrong": it ran, and it may have moved things.
        Ok(process.wait_for_exit().unwrap_or(u32::MAX))
    }
}

pub struct CleanState {
    core: Mutex<Option<Arc<Core>>>,
    /// What the last Leftovers list held, with the confidence it gave each row.
    listed: Mutex<Listing>,
    /// What the last Suggestions list held, by row id.
    pub(crate) suggested: Mutex<Listing>,
    /// What the last "what's left" list of each uninstalled app held, by app id.
    uninstall_listed: Mutex<HashMap<String, Listing>>,
    /// The uninstallers this run has started. Lives as long as the app, hidden window or not.
    uninstalls: Uninstalls,
    shared: Arc<Shared>,
    /// The files `day_files` last listed, by id: the only files a `Picked` request can name.
    picked: Mutex<PickedStore>,
    /// Sends events to the window; set once the app exists.
    emit: Mutex<Option<Arc<Emit>>>,
    /// Removals and put-backs in flight, so Quit can wait for them (and their history write).
    busy: Mutex<Busy>,
    idle: Condvar,
}

#[derive(Default)]
struct Busy {
    running: u32,
    quitting: bool,
}

/// Counts one removal or put-back in flight until it drops.
struct InFlight<'a>(&'a CleanState);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let mut b = self.0.busy.lock().unwrap_or_else(|e| e.into_inner());
        b.running = b.running.saturating_sub(1);
        if b.running == 0 {
            self.0.idle.notify_all();
        }
    }
}

impl Default for CleanState {
    fn default() -> Self {
        CleanState {
            core: Mutex::new(None),
            listed: Mutex::new(Listing::new()),
            suggested: Mutex::new(Listing::new()),
            uninstall_listed: Mutex::new(HashMap::new()),
            uninstalls: Uninstalls::default(),
            shared: Arc::new(Shared::default()),
            picked: Mutex::new(PickedStore::default()),
            emit: Mutex::new(None),
            busy: Mutex::new(Busy::default()),
            idle: Condvar::new(),
        }
    }
}

impl CleanState {
    /// Lets the state talk to the window on `seek://clean`.
    pub fn set_app(&self, app: AppHandle) {
        let emit: Arc<Emit> = Arc::new(move |v| {
            let _ = app.emit(CLEAN_EVENT_CHANNEL, v);
        });
        *self.emit.lock().unwrap_or_else(|e| e.into_inner()) = Some(emit);
    }

    fn emitter(&self) -> Arc<Emit> {
        self.emit.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| Arc::new(|_| {}))
    }

    /// The engine, built on first use. If Windows can't name the protected places this is a plain
    /// error and nothing can be scanned or removed; it is tried again next time.
    pub(crate) fn core(&self) -> Result<Arc<Core>, String> {
        let mut slot = self.core.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let places = Places::from_system().map_err(|e| format!("Cleanup can't run safely on this PC: {e}"))?;
        let core = Arc::new(Core::real(places));
        *slot = Some(core.clone());
        Ok(core)
    }

    /// Called by the look loop with how long the window has been hidden (`None` while it shows).
    /// When the results are due to go they are dropped, the engine forgets its reviews, and a
    /// window that is listening is told so it can let go of the groups.
    pub fn window_hidden_for(&self, hidden_for: Option<Duration>) {
        if !should_drop_results(self.shared.is_running(), self.shared.finished_ago(), hidden_for) {
            return;
        }
        let had_results = self.shared.drop_results();
        // The app icons go with the results: they are cheap to extract again.
        apps::clear_icon_cache();
        if let Some(core) = self.core.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            core.engine.drop_reviews();
            // The snapshot of installed apps and running programs goes too; the next use reads it again.
            if let Some(claims) = &core.claims {
                claims.refresh();
            }
        }
        if had_results {
            (*self.emitter())(json!({ "type": "dropped" }));
        }
    }

    /// Counts a removal or put-back as in flight. Refused once Quit has begun: it would be cut off.
    fn begin(&self) -> Result<InFlight<'_>, String> {
        let mut b = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if b.quitting {
            return Err("Seek is closing. Nothing was changed.".into());
        }
        b.running += 1;
        Ok(InFlight(self))
    }

    /// Quit: refuses new removals, then waits up to `limit` for the ones running (including their
    /// history write). True when none is left. Sleeps on a condition variable; it never spins.
    pub fn finish_in_flight(&self, limit: Duration) -> bool {
        let mut b = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        b.quitting = true;
        let deadline = Instant::now() + limit;
        while b.running > 0 {
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                return false;
            };
            b = self.idle.wait_timeout(b, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// The update that `finish_in_flight` made way for didn't start: removals are allowed again.
    pub fn keep_running(&self) {
        self.busy.lock().unwrap_or_else(|e| e.into_inner()).quitting = false;
    }

    /// Removes the chosen items of a review, then takes what was moved out of the results so it
    /// cannot come back through `clean_scan_state`.
    /// `run` tags every history entry as auto-clean's (`None` = the user's own removal).
    pub(crate) fn commit(&self, core: &Core, token: &str, ids: &[u32], protected: &[String], run: Option<&str>) -> Result<CommitResult, String> {
        let _flying = self.begin()?;
        // The window's progress bar: at most one message every 100 ms, and always the last one.
        let emit = self.emitter();
        let last = Mutex::new(None::<Instant>);
        let tell = |p: seek_clean::model::Removing| {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            if p.done < p.total && last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
                return;
            }
            *last = Some(Instant::now());
            if let Ok(serde_json::Value::Object(mut v)) = serde_json::to_value(&p) {
                v.insert("type".into(), "removing".into());
                emit(serde_json::Value::Object(v));
            }
        };
        let result = core.engine.commit_with(token, ids, protected, run, &tell)?;
        let moved: Vec<String> = result.items.iter().filter(|i| i.outcome.removed()).map(|i| i.path.clone()).collect();
        if !moved.is_empty() {
            self.shared.prune(&moved, &downloads_like());
        }
        Ok(result)
    }
}

// ---- talking to the service --------------------------------------------------------------------

fn unexpected(r: Response) -> String {
    tracing::warn!("unexpected reply from the service: {r:?}");
    "The Seek service gave an answer the app didn't expect.".to_string()
}

/// The drives and PCs the service knows, and which of them is this PC.
pub(crate) async fn fetch_context(link: &ServiceLink) -> Result<Context, String> {
    let devices = match link.request(Request::ListDevices).await? {
        Response::Devices { devices } => devices,
        other => return Err(unexpected(other)),
    };
    let mut pc_names = HashMap::new();
    let peers = match link.request(Request::ListPeers).await {
        Ok(Response::Peers { this_pc, peers, .. }) => {
            pc_names.extend(peers.into_iter().map(|p| (p.host_id, p.name)));
            Ok(this_pc.host_id)
        }
        Ok(other) => Err(unexpected(other)),
        Err(e) => Err(e),
    };
    if let Ok(Response::Hub { hub: Some(hub) }) = link.request(Request::HubStatus).await {
        pc_names.extend(hub.pcs.into_iter().map(|p| (p.host_id, p.name)));
    }
    let this_host = this_host_of(peers, &devices)?;
    Ok(Context { devices, this_host, pc_names })
}

async fn fetch_stale(link: &ServiceLink) -> Result<Vec<StaleFile>, String> {
    match link.request(Request::StaleData).await? {
        Response::StaleData { files } => Ok(files),
        other => Err(unexpected(other)),
    }
}

async fn fetch_page(link: &ServiceLink, ids: Vec<DeviceId>, cursor: Option<u64>) -> Page {
    let req = Request::SameSizeFiles { min_size: MIN_DUPLICATE_BYTES, device_ids: ids, cursor, limit: PAGE_LIMIT };
    match link.request(req).await? {
        Response::SameSizeFiles { groups, next } => Ok((groups, next)),
        other => Err(unexpected(other)),
    }
}

/// Folders (by name or full path) that hold things people download or throw away; a copy outside
/// them is the better one to keep.
fn downloads_like() -> Vec<String> {
    vec!["Downloads".to_string(), "Temp".to_string(), "Tmp".to_string(), std::env::temp_dir().to_string_lossy().into_owned()]
}

/// The scan itself: all the paging first, on its own connection, then the reading, which needs
/// nothing from the service. The connection is closed before the first file is read.
#[allow(clippy::too_many_arguments)]
async fn scan_job(
    shared: Arc<Shared>,
    gen: u64,
    emit: Arc<Emit>,
    core: Arc<Core>,
    link: Arc<ServiceLink>,
    plan: ScanPlan,
    protected: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
    fast: Arc<AtomicBool>,
) {
    if plan.nothing_local {
        return;
    }
    let collected = {
        let conn = &*link;
        collect(|ids, cursor| fetch_page(conn, ids, cursor), &plan, &cancel).await
    };
    drop(link);
    for notice in [&collected.local_notice, &collected.linked_notice].into_iter().flatten() {
        shared.add_notice(gen, notice, &*emit);
    }
    shared.keep_linked(gen, collected.linked);
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let batches = collected.batches;
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let sh = shared.clone();
        run_guarded(
            &shared,
            gen,
            &*emit,
            std::panic::AssertUnwindSafe(|| {
                // What earlier scans read, for this scan only, then written back and let go.
                let path = remember::default_path();
                let mut memory = Remembered::load(&path);
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    dupes::scan(batches, &core.places, &protected, &ScanFacts::default(), &downloads_like(), &mut memory, &fast, &cancel, |e| {
                        sh.on_event(gen, e, &*emit)
                    })
                }));
                // What was read is remembered even when the scan panicked.
                if let Err(e) = memory.save(&path) {
                    tracing::warn!("couldn't remember what the scan read: {e}");
                }
                // `run_guarded` reports the panic and sends the one `done`.
                if let Err(payload) = outcome {
                    std::panic::resume_unwind(payload);
                }
            }),
        );
    })
    .await;
}

// ---- commands ----------------------------------------------------------------------------------

type Clean<'a> = State<'a, Arc<CleanState>>;

#[tauri::command]
pub async fn clean_scan_start(clean: Clean<'_>, device_ids: Vec<DeviceId>) -> Result<(), String> {
    let core = clean.core()?;
    let protected: Vec<PathBuf> = settings::protected_paths_strict()?.into_iter().map(PathBuf::from).collect();
    let emit = clean.emitter();
    // Running, with its cancel flag, from now: a Cancel while the service is being asked stops the scan.
    let (gen, cancel) = clean.shared.begin()?;
    let fast = clean.shared.lock().fast.clone();
    // The paging has a connection of its own, closed when the paging is over.
    let link = Arc::new(ServiceLink::default());
    let plan = match fetch_context(&link).await {
        Ok(ctx) => plan_scan(&device_ids, &ctx.devices, ctx.this_host, &ctx.pc_names),
        Err(e) => {
            clean.shared.abort(gen);
            return Err(e);
        }
    };
    if let Some(n) = &plan.notice {
        clean.shared.add_notice(gen, n, &*emit);
    }
    let shared = clean.shared.clone();
    tauri::async_runtime::spawn(async move {
        let worker = tauri::async_runtime::spawn(scan_job(shared.clone(), gen, emit.clone(), core, link, plan, protected, cancel, fast));
        // Whatever happened to the worker, a panic included, the window hears `done` and the scan stops running.
        if let Err(e) = worker.await {
            tracing::error!("the duplicate scan job failed: {e}");
            shared.add_notice(gen, SCAN_STOPPED, &*emit);
        }
        shared.finish(gen, &*emit);
    });
    Ok(())
}

#[tauri::command(async)]
pub fn clean_scan_cancel(clean: Clean<'_>) {
    clean.shared.cancel();
}

#[tauri::command(async)]
pub fn clean_scan_faster(clean: Clean<'_>, on: bool) {
    clean.shared.set_fast(on);
}

/// Bytes used by what scans remember.
#[tauri::command(async)]
pub fn clean_remembered() -> u64 {
    remember::bytes(&remember::default_path())
}

#[tauri::command(async)]
pub fn clean_forget() -> Result<(), String> {
    remember::forget(&remember::default_path()).map_err(|e| format!("Couldn't clear it: {e}"))
}

#[tauri::command(async)]
pub fn clean_scan_state(clean: Clean<'_>) -> ScanState {
    clean.shared.state()
}

/// Leftover folders on this PC plus Seek's own stale files. The folder walk runs on a thread of
/// its own, so the window stays alive, and the service is asked meanwhile.
#[tauri::command]
pub async fn clean_leftovers(clean: Clean<'_>, link: State<'_, Arc<ServiceLink>>) -> Result<Vec<LeftoverRow>, String> {
    let core = clean.core()?;
    let own_link: Arc<ServiceLink> = (*link).clone();
    let walk = tauri::async_runtime::spawn_blocking(move || scan_folders(&core, own_link));
    let stale = fetch_stale(&link).await;
    let folders = walk.await.map_err(|e| format!("Looking for leftovers stopped unexpectedly: {e}"))?;
    let known = stale.clone().unwrap_or_default();
    let mut rows = merge_leftovers(folders, stale);
    *clean.listed.lock().unwrap_or_else(|e| e.into_inner()) = listing_of(&mut rows, Why::Leftover, &known);
    Ok(rows)
}

/// The installed apps, with their icons. Reading the registry and pulling icons out of exe files
/// runs on a thread of its own so the window stays alive; icons are cached after the first call.
#[tauri::command]
pub async fn clean_apps() -> Result<Vec<AppRow>, String> {
    tauri::async_runtime::spawn_blocking(apps::try_list)
        .await
        .map_err(|e| format!("Listing the installed apps stopped unexpectedly: {e}"))?
}

#[tauri::command]
pub async fn clean_prepare(clean: Clean<'_>, link: State<'_, Arc<ServiceLink>>, req: PrepareRequest) -> Result<Prepared, String> {
    let core = clean.core()?;
    let protected = settings::protected_paths_strict()?;
    let candidates = match req {
        PrepareRequest::Duplicates { scan, groups } => {
            let copies = clean.shared.resolve(scan, &groups)?;
            // Which copies are on this PC is asked of the service now, not remembered from the scan.
            let ctx = fetch_context(&link).await?;
            let owners = owners_of(&ctx.devices, ctx.this_host, &ctx.pc_names);
            candidates_from_copies(copies, &owners)
        }
        PrepareRequest::Folders { why, ids, app_id } => {
            let leftovers = clean.listed.lock().unwrap_or_else(|e| e.into_inner());
            let uninstalls = clean.uninstall_listed.lock().unwrap_or_else(|e| e.into_inner());
            resolve_rows(why, app_id.as_deref(), &ids, &leftovers, &uninstalls)?
        }
        PrepareRequest::Picked { ids } => clean.picked.lock().unwrap_or_else(|e| e.into_inner()).resolve(&ids)?,
        PrepareRequest::Suggestions { ids } => {
            let listed = clean.suggested.lock().unwrap_or_else(|e| e.into_inner());
            ids.iter().map(|id| listed.get(id).cloned().ok_or_else(|| NOT_LISTED.to_string())).collect::<Result<_, _>>()?
        }
        PrepareRequest::Stale { ids } => {
            let found = resolve_rows(Why::Leftover, None, &ids, &clean.listed.lock().unwrap_or_else(|e| e.into_inner()), &HashMap::new())?;
            if !found.iter().all(|c| matches!(c, Candidate::StaleFile { .. })) {
                return Err("Those aren't Seek's own stale files.".to_string());
            }
            found
        }
    };
    // Which files are stale is asked again now, only when the request holds one.
    let candidates = if candidates.iter().any(|c| matches!(c, Candidate::StaleFile { .. })) {
        still_stale(candidates, &fetch_stale(&link).await?)
    } else {
        candidates
    };
    tauri::async_runtime::spawn_blocking(move || core.engine.prepare(candidates, &protected))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn clean_commit(clean: Clean<'_>, token: String, ids: Vec<u32>) -> Result<CommitResult, String> {
    let core = clean.core()?;
    let protected = settings::protected_paths_strict()?;
    let state: Arc<CleanState> = (*clean).clone();
    // Removal happens on a thread of its own; the engine lets one commit run at a time.
    tauri::async_runtime::spawn_blocking(move || state.commit(&core, &token, &ids, &protected, None))
        .await
        .map_err(|e| e.to_string())?
}

/// Past removals, newest first. A history that can't be read is an error with its reason; a damaged
/// file is set aside the next time Seek removes something.
#[tauri::command]
pub async fn clean_history() -> Result<Vec<history::Entry>, String> {
    tauri::async_runtime::spawn_blocking(|| History::open_default().try_list())
        .await
        .map_err(|e| format!("Reading Recently removed stopped unexpectedly: {e}"))?
}

/// Puts the listed entries back from the Recycle Bin. Restoring is COM on a thread of its own.
#[tauri::command]
pub async fn clean_put_back(clean: Clean<'_>, entry_ids: Vec<String>) -> Result<Vec<PutBackResult>, String> {
    let state: Arc<CleanState> = (*clean).clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _flying = state.begin()?;
        // Windows' own prompt, if one ever shows, opens over Seek's window.
        let bin = ShellBin { owner: MAIN_HWND.load(Ordering::Relaxed) };
        Ok(history::put_back_ids(&History::open_default(), &bin, &entry_ids))
    })
    .await
    .map_err(|e| format!("Putting back stopped unexpectedly: {e}"))?
}

// ---- uninstalling -------------------------------------------------------------------------------------

/// Starts the app's own uninstaller. The command is read from the registry here, by the app id
/// alone: nothing the window sends is ever run. The real launcher is made only in this function.
#[tauri::command]
pub async fn uninstall_start(clean: Clean<'_>, app_id: String) -> Result<(), String> {
    let state: Arc<CleanState> = (*clean).clone();
    // Reading the registry, and an admin prompt if Windows asks for one, can take a while.
    tauri::async_runtime::spawn_blocking(move || state.uninstalls.start(&ShellLauncher, apps::found_by_id(&app_id)))
        .await
        .map_err(|e| format!("Starting the uninstaller stopped unexpectedly: {e}"))?
}

/// Where the uninstall of this app stands: running, finished (the process ended and the registry
/// entry is gone) or unresolved (it ended, and the entry was still there five minutes later).
#[tauri::command(async)]
pub fn uninstall_state(clean: Clean<'_>, app_id: String) -> Result<UninstallPhase, String> {
    clean.uninstalls.state(&app_id)
}

/// What the uninstaller of this app left behind. The list is remembered as the only thing a
/// review for this app may ask to remove.
#[tauri::command]
pub async fn uninstall_leftovers(clean: Clean<'_>, link: State<'_, Arc<ServiceLink>>, app_id: String) -> Result<Vec<LeftoverRow>, String> {
    let core = clean.core()?;
    let state: Arc<CleanState> = (*clean).clone();
    let own_link: Arc<ServiceLink> = (*link).clone();
    let id = app_id.clone();
    let mut rows = tauri::async_runtime::spawn_blocking(move || {
        // Refused while Windows still lists the app: nothing is "left" of something still installed.
        let app = state.uninstalls.leftovers_for(&id)?;
        // The engine's own claims are read afresh too, so the review that follows agrees with this list.
        if let Some(c) = &core.claims {
            c.refresh();
        }
        let claims = LiveClaims::new();
        let installed = claims::read_installed_names();
        Ok::<_, String>(leftovers::for_app(&app, &core.places, &claims, &installed, &ServiceIndex(own_link)))
    })
    .await
    .map_err(|e| format!("Looking for what was left behind stopped unexpectedly: {e}"))??;
    clean.uninstall_listed.lock().unwrap_or_else(|e| e.into_inner()).insert(app_id, listing_of(&mut rows, Why::Uninstall, &[]));
    Ok(rows)
}

#[tauri::command]
pub async fn open_recycle_bin() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(shell::open_recycle_bin)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| "Windows couldn't open the Recycle Bin.".to_string())
}

#[cfg(test)]
mod tests;
