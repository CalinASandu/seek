//! Recently removed: every removal Seek makes is written to `%APPDATA%\Seek\cleanup-history.json`,
//! and an item still in the Recycle Bin can be put back from it.
//!
//! The file is `{ "version": 1, "entries": [...] }`, oldest first. Every change is read, merged and
//! written back under one process-wide lock, through a temp file and a rename, so two writers never
//! lose each other's entries and a crash never leaves half a file. Nothing in this module deletes a
//! file: a file that can't be read is renamed aside, never removed.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};

use crate::model::Why;

/// The history keeps this many entries; older ones fall off the front.
pub const MAX_ENTRIES: usize = 10_000;

/// How long the final rename keeps trying when something (a virus scanner, a reader) holds the file.
const RENAME_WAIT: Duration = Duration::from_secs(1);
const RENAME_RETRY: Duration = Duration::from_millis(50);

const NO_APPDATA: &str = "Windows didn't say where Recently removed is kept (no APPDATA folder).";
const NEWER_WRITE: &str = "Recently removed was written by a newer Seek, so this one won't change it.";
const NEWER_READ: &str = "Recently removed was written by a newer Seek, so this one can't show it.";
const NEEDS_ADMIN: &str = "Needs admin: restore it from the Recycle Bin.";
const BACK_IN_FOLDER: &str = "It's back in its folder.";
const DAMAGED: &str = "Recently removed is damaged and can't be read. It is set aside and started again the next time Seek removes something.";

/// One removal, or one item that was asked for and left in place.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Unique across processes and runs: time, process id and a counter.
    pub id: String,
    /// When the item was moved (for an item left in place, when the commit ended), unix epoch
    /// milliseconds. Put back expects the Recycle Bin's deletion date close to this.
    pub time_ms: i64,
    pub original_path: String,
    pub size: u64,
    pub why: Why,
    /// Where it went in the Recycle Bin; `None` when it was left in place.
    pub bin_path: Option<String>,
    /// Why it was not moved; `None` when it was.
    pub left_reason: Option<String>,
    /// When it was put back, if it was.
    #[serde(default)]
    pub put_back_ms: Option<i64>,
    /// The admin step moved it. The restore verb can't be trusted to do that without a Windows
    /// prompt, so Put back refuses it and points at the Recycle Bin.
    #[serde(default)]
    pub needs_admin: bool,
    /// Deleted for good (Windows-level clutter): never in the Recycle Bin, never put back.
    #[serde(default)]
    pub deleted: bool,
    /// The auto-clean run that removed it; `None` for a removal by hand. Only these are ever
    /// emptied from the Recycle Bin by Seek.
    #[serde(default)]
    pub run: Option<String>,
}

/// What putting one entry back came to.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PutBackResult {
    pub id: String,
    pub restored: bool,
    /// Plain-words reason when it could not be put back, or a note when it was put back but
    /// Recently removed could not record that.
    pub reason: Option<String>,
}

/// One item to put back: its Recycle Bin file path, where it goes, and when it was removed.
pub type RestoreJob = (String, PathBuf, i64);

/// The Recycle Bin, as put back needs it. The real one is [`ShellBin`].
pub trait BinRestore {
    /// Puts the bin item at `bin_path` back at `original`. `deleted_near_ms` is when the removal
    /// was recorded: the item must have been deleted close to then. An item the bin no longer
    /// lists is "No longer in the Recycle Bin."; a bin that can't be listed says so.
    fn restore(&self, bin_path: &str, original: &Path, deleted_near_ms: i64) -> Result<(), String>;

    /// For each bin path, whether the bin still lists it, from one listing of the bin. Asked only
    /// for entries whose original path is taken: an item the bin no longer lists is back in its
    /// folder. The default says "listed", which keeps the refusal.
    fn listed(&self, bin_paths: &[String]) -> Result<Vec<bool>, String> {
        Ok(vec![true; bin_paths.len()])
    }

    /// A batch, one answer per job in order. The real one lists the bin once for all of them.
    fn restore_all(&self, jobs: &[RestoreJob]) -> Vec<Result<(), String>> {
        jobs.iter().map(|(b, o, t)| self.restore(b, o, *t)).collect()
    }
}

/// The real Recycle Bin, through the shell's own restore verb.
pub struct ShellBin {
    /// The window (an HWND as a number, 0 for none) any prompt of Windows opens over.
    pub owner: isize,
}

impl BinRestore for ShellBin {
    fn restore(&self, bin_path: &str, original: &Path, deleted_near_ms: i64) -> Result<(), String> {
        crate::recycle::restore_near(bin_path, original, deleted_near_ms, self.owner)
    }
    fn restore_all(&self, jobs: &[RestoreJob]) -> Vec<Result<(), String>> {
        crate::recycle::restore_many(jobs, self.owner)
    }
    fn listed(&self, bin_paths: &[String]) -> Result<Vec<bool>, String> {
        crate::recycle::bin_lists(bin_paths)
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A fresh entry id: time, process id and a counter, so no two are alike across runs and processes.
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}-{}", now_ms(), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// An OS error in plain words: Rust's text without its trailing "(os error N)".
pub fn plain_io(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(i) if text.ends_with(')') => text[..i].to_string(),
        _ => text,
    }
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    entries: &'a [Entry],
}

#[derive(Deserialize)]
struct FileIn {
    entries: Vec<Entry>,
}

enum Parsed {
    Entries(Vec<Entry>),
    /// A version this Seek doesn't know: never read as damaged, never touched.
    Newer,
    Damaged,
}

fn parse(bytes: &[u8]) -> Parsed {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Parsed::Damaged;
    };
    match v.get("version").and_then(serde_json::Value::as_u64) {
        Some(1) => serde_json::from_value::<FileIn>(v).map_or(Parsed::Damaged, |f| Parsed::Entries(f.entries)),
        Some(n) if n > 1 => Parsed::Newer,
        _ => Parsed::Damaged,
    }
}

/// What a load is for.
#[derive(Clone, Copy, PartialEq)]
enum Load {
    Read,
    /// A change to the file; a file that isn't history is an error.
    Write,
    /// A change to the file; a file that isn't history is set aside and a new one started.
    WriteSettingAside,
}

/// Held by every change to the history file. Only the Seek window writes it (one instance, and the
/// admin helper writes none), so one lock in the process is enough.
static WRITING: Mutex<()> = Mutex::new(());

/// The history file. Holds only where the file is, so it is cheap to share.
pub struct History {
    target: Result<PathBuf, String>,
}

impl History {
    pub fn open(path: impl Into<PathBuf>) -> History {
        History { target: Ok(path.into()) }
    }

    /// The history in `%APPDATA%\Seek`. With no APPDATA there is no history: every call says why.
    pub fn open_default() -> History {
        let target = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("Seek").join("cleanup-history.json"))
            .ok_or_else(|| NO_APPDATA.to_string());
        History { target }
    }

    fn path(&self) -> Result<&Path, String> {
        self.target.as_deref().map_err(Clone::clone)
    }

    /// Reads the file, applies `edit`, writes it back, all under [`WRITING`]. The note is the one
    /// `load` gives when it set a damaged file aside.
    fn change(&self, mode: Load, edit: impl FnOnce(&mut Vec<Entry>)) -> Result<Option<String>, String> {
        let path = self.path()?;
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Recently removed's folder couldn't be made ({}).", plain_io(&e)))?;
        }
        let (mut all, note) = load(path, mode)?;
        edit(&mut all);
        store(path, &all)?;
        Ok(note)
    }

    /// Adds entries (oldest first), keeping the newest [`MAX_ENTRIES`]. A file that can't be read
    /// as history is set aside first and a new one started: the entries are still recorded and
    /// the answer is a note saying so. A file from a newer Seek is never changed (an error).
    pub fn append(&self, entries: &[Entry]) -> Result<Option<String>, String> {
        self.change(Load::WriteSettingAside, |all| {
            all.extend_from_slice(entries);
            if all.len() > MAX_ENTRIES {
                all.drain(..all.len() - MAX_ENTRIES);
            }
        })
    }

    /// Newest first (by when each was moved; a tie keeps the later write first), the one place the
    /// order is made. An error says why the history can't be read; the file is left alone.
    pub fn try_list(&self) -> Result<Vec<Entry>, String> {
        let (mut all, _) = load(self.path()?, Load::Read)?;
        all.reverse();
        all.sort_by_key(|e| std::cmp::Reverse(e.time_ms));
        Ok(all)
    }

    /// Newest first. Empty when the history can't be read; `try_list` says why.
    pub fn list(&self) -> Vec<Entry> {
        self.try_list().unwrap_or_default()
    }

    /// Records, in one write, that these entries were put back. An id no longer in the file is skipped.
    /// Auto-clean emptied these from the Recycle Bin: gone for good, never put back.
    pub fn mark_deleted(&self, ids: &[String]) -> Result<(), String> {
        self.change(Load::Write, |all| {
            for e in all.iter_mut().filter(|e| ids.contains(&e.id)) {
                e.deleted = true;
            }
        })
        .map(drop)
    }

    pub fn mark_put_back(&self, ids: &[String], when_ms: i64) -> Result<(), String> {
        self.change(Load::Write, |all| {
            for e in all.iter_mut().filter(|e| ids.contains(&e.id)) {
                e.put_back_ms = Some(when_ms);
            }
        })
        .map(drop)
    }
}

/// The entries on disk, oldest first, and a note when a damaged file was set aside. No file is no
/// entries. See [`Load`] for what a file that isn't history comes to.
fn load(path: &Path, mode: Load) -> Result<(Vec<Entry>, Option<String>), String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((vec![], None)),
        Err(e) => return Err(format!("Recently removed couldn't be read ({}).", plain_io(&e))),
    };
    match parse(&bytes) {
        Parsed::Entries(entries) => Ok((entries, None)),
        Parsed::Newer => Err(if mode == Load::Read { NEWER_READ } else { NEWER_WRITE }.into()),
        Parsed::Damaged if mode != Load::WriteSettingAside => Err(DAMAGED.into()),
        Parsed::Damaged => {
            let name = set_aside(path)?;
            Ok((vec![], Some(format!("Recently removed couldn't be read, so it was started again. The old file was kept as {name}."))))
        }
    }
}

/// Renames the damaged file to `cleanup-history.corrupt-<random>.json` and returns that name.
fn set_aside(path: &Path) -> Result<String, String> {
    let name = format!("cleanup-history.corrupt-{:016x}.json", RandomState::new().build_hasher().finish());
    rename_new(path, &path.with_file_name(&name))
        .map(|()| name)
        .map_err(|e| format!("Recently removed is damaged, and setting it aside failed ({e})."))
}

/// Renames `from` to `to`, and fails if `to` exists: no replace flag, so a file already there is
/// never overwritten.
fn rename_new(from: &Path, to: &Path) -> Result<(), String> {
    let (from, to) = (HSTRING::from(from.as_os_str()), HSTRING::from(to.as_os_str()));
    // SAFETY: plain call on two NUL-terminated strings that live through it.
    unsafe { MoveFileExW(&from, &to, MOVE_FILE_FLAGS(0)) }.map_err(|e| e.message().trim().to_string())
}

fn rename_retrying(from: &Path, to: &Path) -> std::io::Result<()> {
    let start = Instant::now();
    loop {
        match std::fs::rename(from, to) {
            // 32 sharing violation, 5 access denied: something holds the file for a moment.
            Err(e) if matches!(e.raw_os_error(), Some(32 | 5)) && start.elapsed() < RENAME_WAIT => std::thread::sleep(RENAME_RETRY),
            other => return other,
        }
    }
}

/// Writes the entries to the fixed temp file, flushes it to disk, then renames it over the history.
fn store(path: &Path, entries: &[Entry]) -> Result<(), String> {
    let failed = |e: String| format!("Recently removed couldn't be written ({e}).");
    let bytes = serde_json::to_vec(&FileOut { version: 1, entries }).map_err(|e| failed(e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        rename_retrying(&tmp, path)
    };
    write().map_err(|e| failed(plain_io(&e)))
}

/// An error as the user reads it: without the raw code Windows ends its messages with
/// (`... is not ready. (0x80070015)` becomes `... is not ready.`). Text that doesn't end that way is as it was.
pub fn plain_hresult(text: &str) -> String {
    let trimmed = text.trim_end();
    if let Some(open) = trimmed.rfind(" (0x") {
        let code = &trimmed[open + 4..];
        if let Some(hex) = code.strip_suffix(')') {
            if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return trimmed[..open].to_string();
            }
        }
    }
    text.to_string()
}

fn is_denied(text: &str) -> bool {
    let t = text.to_lowercase();
    ["access is denied", "0x80070005", "requires elevation", "0x800702e4"].iter().any(|m| t.contains(m))
}

fn refuse(entry: &Entry, reason: String) -> PutBackResult {
    PutBackResult { id: entry.id.clone(), restored: false, reason: Some(reason) }
}

/// What can be said about an entry without asking the bin.
enum Ready {
    /// What to restore.
    Go(RestoreJob),
    /// The answer already.
    Refused(PutBackResult),
    /// Something is at the original path, and it was created no later than the removal. If the
    /// entry's bin item is gone too, it is back in its folder (a put back that finished after its
    /// deadline); otherwise it is something new.
    Taken(String),
}

fn ready(entry: &Entry) -> Ready {
    let Some(bin_path) = entry.bin_path.as_deref() else {
        return Ready::Refused(refuse(entry, "It was never moved.".into()));
    };
    if entry.put_back_ms.is_some() {
        return Ready::Refused(refuse(entry, "Already put back.".into()));
    }
    if entry.needs_admin {
        return Ready::Refused(refuse(entry, NEEDS_ADMIN.into()));
    }
    let original = Path::new(&entry.original_path);
    // Anything at all there, even a broken link: restoring over it could lose it.
    if let Ok(md) = std::fs::symlink_metadata(original) {
        // A restored item keeps its creation time; a file made after the removal is something new.
        let created_ms = md.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
        return match created_ms {
            Some(c) if c <= entry.time_ms => Ready::Taken(bin_path.to_string()),
            _ => Ready::Refused(something_new(entry)),
        };
    }
    Ready::Go((bin_path.to_string(), original.to_path_buf(), entry.time_ms))
}

fn something_new(entry: &Entry) -> PutBackResult {
    refuse(entry, crate::recycle::something_new_at(Path::new(&entry.original_path)))
}

fn back_in_folder(entry: &Entry) -> PutBackResult {
    PutBackResult { id: entry.id.clone(), restored: true, reason: Some(BACK_IN_FOLDER.into()) }
}

fn answer(entry: &Entry, restored: Result<(), String>) -> PutBackResult {
    match restored {
        Ok(()) => PutBackResult { id: entry.id.clone(), restored: true, reason: None },
        Err(e) if is_denied(&e) => refuse(entry, NEEDS_ADMIN.into()),
        Err(e) => refuse(entry, plain_hresult(&e)),
    }
}

/// The one planner for put back: each entry is judged without the bin, then the bin is listed once
/// (for entries whose original path is taken) and asked once (for the rest). One answer per entry,
/// in order. Never touches the history; the caller records the successes.
fn restore_entries(entries: &[&Entry], bin: &dyn BinRestore) -> Vec<PutBackResult> {
    let steps: Vec<Ready> = entries.iter().map(|e| ready(e)).collect();
    let taken: Vec<String> = steps.iter().filter_map(|r| if let Ready::Taken(b) = r { Some(b.clone()) } else { None }).collect();
    let mut listed = if taken.is_empty() { vec![].into_iter() } else { bin.listed(&taken).unwrap_or_default().into_iter() };
    let jobs: Vec<RestoreJob> = steps.iter().filter_map(|r| if let Ready::Go(j) = r { Some(j.clone()) } else { None }).collect();
    let mut restored = if jobs.is_empty() { vec![] } else { bin.restore_all(&jobs) }.into_iter();
    entries
        .iter()
        .zip(steps)
        .map(|(entry, step)| match step {
            Ready::Refused(refusal) => refusal,
            Ready::Taken(_) => match listed.next() {
                Some(false) => back_in_folder(entry),
                _ => something_new(entry),
            },
            Ready::Go(_) => answer(entry, restored.next().unwrap_or_else(|| Err("The Recycle Bin gave no answer.".into()))),
        })
        .collect()
}

/// Puts one entry back. Never touches the history; the caller records a success.
pub fn put_back(entry: &Entry, bin: &dyn BinRestore) -> PutBackResult {
    restore_entries(&[entry], bin).remove(0)
}

/// Puts back every listed entry and records the successes in one history write.
pub fn put_back_ids(history: &History, bin: &dyn BinRestore, ids: &[String]) -> Vec<PutBackResult> {
    let entries = match history.try_list() {
        Ok(e) => e,
        Err(why) => {
            return ids.iter().map(|id| PutBackResult { id: id.clone(), restored: false, reason: Some(why.clone()) }).collect();
        }
    };
    let looked: Vec<Option<&Entry>> = ids.iter().map(|id| entries.iter().find(|e| &e.id == id)).collect();
    let found: Vec<&Entry> = looked.iter().flatten().copied().collect();
    let mut answers = restore_entries(&found, bin).into_iter();
    let mut results: Vec<PutBackResult> = ids
        .iter()
        .zip(&looked)
        .map(|(id, entry)| match entry {
            Some(_) => answers.next().expect("one answer per entry"),
            None => PutBackResult { id: id.clone(), restored: false, reason: Some("That entry is no longer in Recently removed.".into()) },
        })
        .collect();
    let done: Vec<String> = results.iter().filter(|r| r.restored).map(|r| r.id.clone()).collect();
    if !done.is_empty() {
        if let Err(e) = history.mark_put_back(&done, now_ms()) {
            for r in results.iter_mut().filter(|r| r.restored) {
                r.reason = Some(format!("Recently removed couldn't record it. {e}"));
            }
        }
    }
    results
}

#[cfg(test)]
mod tests;
