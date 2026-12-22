//! Recycling through `IFileOperation`, and restoring through the Recycle Bin shell folder.
//!
//! This is the Task 1 spike: it records exactly what the progress sink reports, so later tasks
//! can decide what counts as proof that an item reached the bin.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::facts::Recycler;
use crate::paths::{is_plain_drive_path, Com};

use windows::core::{implement, Interface, BOOL, HRESULT, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, COINIT};
use windows::Win32::UI::Shell::{
    FileOperation, FILEOPERATION_FLAGS, IContextMenu, IEnumShellItems, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, IShellItem2, SHCreateItemFromParsingName,
    SHGetKnownFolderItem, BHID_EnumItems, BHID_SFUIObject, CMINVOKECOMMANDINFO,
    FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_NO_UI, FOLDERID_RecycleBinFolder,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu};

/// One `PostDeleteItem` call.
#[derive(Debug, Clone, Default)]
pub struct PostRecord {
    /// `dwFlags` (TSF_*).
    pub flags: u32,
    /// `hrDelete` as a raw HRESULT.
    pub hr_delete: i32,
    /// `psiNewlyCreated`'s file system path, when Windows gave one.
    pub new_path: Option<String>,
    /// `psiNewlyCreated`'s parsing name.
    pub new_parsing_name: Option<String>,
    /// True when `psiNewlyCreated` was null.
    pub new_item_missing: bool,
}

/// What Windows reported for one recycled item, call by call.
#[derive(Debug, Clone, Default)]
pub struct RecycleReport {
    /// `dwFlags` of every `PreDeleteItem` call (TSF_*; `TSF_DELETE_RECYCLE_IF_POSSIBLE` = 0x80).
    pub pre_flags: Vec<u32>,
    /// Every `PostDeleteItem` call, in order.
    pub posts: Vec<PostRecord>,
    /// The error `DeleteItem`/`PerformOperations` returned, if any.
    pub perform_error: Option<String>,
    /// The raw HRESULT of `perform_error`.
    pub perform_hr: Option<i32>,
    /// The sink refused an item in `PreDeleteItem` because Windows did not say it would recycle it.
    pub refused_no_recycle: bool,
    /// `GetAnyOperationsAborted`.
    pub aborted: bool,
}

impl RecycleReport {
    /// The bin location from the first successful `PostDeleteItem` that carried one.
    pub fn bin_location(&self) -> Option<&str> {
        self.posts
            .iter()
            .filter(|p| p.hr_delete >= 0)
            .find_map(|p| p.new_path.as_deref().or(p.new_parsing_name.as_deref()))
    }

    /// The bin location, but only if everything Windows reported backs it up: at least one
    /// `PostDeleteItem`, and every successful one carrying a location under `$Recycle.Bin`.
    /// A successful post without a location may be a permanent delete hiding next to a real one.
    pub fn confirmed_location(&self) -> Result<&str, String> {
        if self.posts.is_empty() {
            return Err("Windows reported no result for the item".into());
        }
        let mut first = None;
        for p in self.posts.iter().filter(|p| p.hr_delete >= 0) {
            match p.new_path.as_deref().or(p.new_parsing_name.as_deref()) {
                Some(loc) if loc.to_ascii_lowercase().contains("$recycle.bin") => {
                    first.get_or_insert(loc);
                }
                Some(loc) => return Err(format!("Windows reported a location outside the Recycle Bin: {loc}")),
                None => return Err("Windows reported no Recycle Bin location for the item".into()),
            }
        }
        first.ok_or_else(|| "Windows reported no Recycle Bin location for the item".into())
    }
}

#[derive(Default)]
struct Rec {
    report: RecycleReport,
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    rec: Arc<Mutex<Rec>>,
    /// Probe mode: refuse the item right after `PreDeleteItem` is recorded, so nothing is deleted.
    abort_after_pre: bool,
    /// Refuse any item whose `PreDeleteItem` flags lack `TSF_DELETE_RECYCLE_IF_POSSIBLE`.
    require_recycle_bit: bool,
}

/// `TSF_DELETE_RECYCLE_IF_POSSIBLE`: Windows intends to recycle, not delete for good.
const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x80;

fn pwstr_to_string(p: PWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: shell returned a NUL-terminated CoTaskMem string; freed right after copying.
    let s = unsafe { p.to_string().ok() };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn item_path(item: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    // SAFETY: plain COM call on a live item.
    unsafe { item.GetDisplayName(kind).ok().and_then(pwstr_to_string) }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _hrresult: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _n: &PCWSTR, _hr: HRESULT, _c: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR, _hr: HRESULT, _c: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(&self, _f: u32, _i: windows::core::Ref<IShellItem>, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR, _hr: HRESULT, _c: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, dwflags: u32, _psiitem: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        let refuse = self.abort_after_pre
            || (self.require_recycle_bit && dwflags & TSF_DELETE_RECYCLE_IF_POSSIBLE == 0);
        if let Ok(mut g) = self.rec.lock() {
            g.report.pre_flags.push(dwflags);
            if self.require_recycle_bit && dwflags & TSF_DELETE_RECYCLE_IF_POSSIBLE == 0 {
                g.report.refused_no_recycle = true;
            }
        } else {
            return Err(windows::Win32::Foundation::E_ABORT.into());
        }
        if refuse {
            return Err(windows::Win32::Foundation::E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, dwflags: u32, _psiitem: windows::core::Ref<IShellItem>, hrdelete: HRESULT, psinewlycreated: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        let mut new_path = None;
        let mut new_parsing = None;
        let mut missing = true;
        if let Some(item) = psinewlycreated.as_ref() {
            missing = false;
            new_path = item_path(item, SIGDN_FILESYSPATH);
            new_parsing = item_path(item, windows::Win32::UI::Shell::SIGDN_DESKTOPABSOLUTEPARSING);
        }
        if let Ok(mut g) = self.rec.lock() {
            g.report.posts.push(PostRecord {
                flags: dwflags,
                hr_delete: hrdelete.0,
                new_path,
                new_parsing_name: new_parsing,
                new_item_missing: missing,
            });
        }
        Ok(())
    }
    fn PreNewItem(&self, _f: u32, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(&self, _f: u32, _d: windows::core::Ref<IShellItem>, _n: &PCWSTR, _t: &PCWSTR, _a: u32, _hr: HRESULT, _i: windows::core::Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _t: u32, _s: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Runs `f` on a fresh thread whose COM apartment is single-threaded.
fn on_sta<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    std::thread::spawn(move || {
        let _com = Com::enter(COINIT(0))?;
        f()
    })
    .join()
    .map_err(|_| "COM thread panicked".to_string())?
}

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Sends one path to the Recycle Bin and returns what the progress sink reported.
///
/// Errors if Windows fails the operation, reports a failed `hrDelete`, or never reports a
/// location under `$Recycle.Bin`. Success without a reported bin location is a failure, because
/// the item may then have been permanently deleted. NOTE: the file may already be gone when this
/// returns `Err` for a missing location; callers must treat that as "possibly destroyed".
pub fn recycle_one(path: &Path) -> Result<RecycleReport, String> {
    if !is_plain_drive_path(path) {
        return Err(format!(
            "Seek only recycles files given by a full drive path, not {}",
            path.display()
        ));
    }
    let report = run(path, false, 0, true)?;
    report.confirmed_location()?;
    Ok(report)
}

/// The real recycler: one `IFileOperation` for the one path.
pub struct ShellRecycler;

impl Recycler for ShellRecycler {
    fn recycle(&self, path: &Path) -> Result<String, String> {
        // `recycle_one` already confirmed the location; the first successful post carries it.
        let report = recycle_one(path)?;
        report
            .bin_location()
            .map(str::to_string)
            .ok_or_else(|| "Windows reported no Recycle Bin location for the item".to_string())
    }
}

/// The cause of one item not reaching the bin, as a clause with no full stop and no word on what
/// became of the item: the engine alone knows whether it was left in place or lost.
pub(crate) fn failure_text(path: &Path, hr: i32) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    match hr as u32 {
        // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, COPYENGINE_E_SHARING_VIOLATION_SRC
        // (0x80270027 is what a file held open with no sharing really gives, seen on this PC).
        0x8007_0020 | 0x8007_0021 | 0x8027_0027 => {
            format!("{name} is in use by another program")
        }
        // E_ACCESSDENIED, COPYENGINE_E_ACCESS_DENIED_SRC
        0x8007_0005 | 0x8027_0021 => format!("Windows denied access to {name}"),
        h => format!("Windows reported error 0x{h:08X} for {name}"),
    }
}

/// Asks Windows to recycle `path` but refuses it in `PreDeleteItem`, so nothing is deleted.
/// Returns what the sink saw before the refusal. Used by the spike to see the flags Windows
/// gives for an item that will not fit the bin.
pub fn probe_pre_delete(path: &Path) -> Result<RecycleReport, String> {
    run(path, true, 0, false)
}

/// Spike only (cargo feature `spike`, so production code cannot reach it): runs the same recycle
/// with `extra_flags` added to the operation flags and never turns a missing location or a failed
/// operation into an error, so tests can see what the sink reports when Windows permanently
/// deletes. The deleted file is gone for good. Never use this outside tests on files the test
/// created.
#[cfg(feature = "spike")]
pub fn observe_recycle(path: &Path, extra_flags: u32) -> Result<RecycleReport, String> {
    run(path, false, extra_flags, false)
}

fn run(path: &Path, abort_after_pre: bool, extra_flags: u32, strict: bool) -> Result<RecycleReport, String> {
    let path = path.to_path_buf();
    on_sta(move || {
        let rec = Arc::new(Mutex::new(Rec::default()));
        let w_path = wide(&path);
        // SAFETY: all COM objects live on this thread and are dropped before CoUninitialize.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w_path.as_ptr()), None)
                .map_err(|e| format!("cannot open item: {e}"))?;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
                .map_err(|e| format!("cannot create IFileOperation: {e}"))?;
            op.SetOperationFlags(
                FOFX_RECYCLEONDELETE | FOF_NO_UI | FOFX_EARLYFAILURE | FILEOPERATION_FLAGS(extra_flags),
            )
                .map_err(|e| format!("cannot set flags: {e}"))?;
            let sink: IFileOperationProgressSink = Sink {
                rec: rec.clone(),
                abort_after_pre,
                require_recycle_bit: strict,
            }
            .into();
            let cookie = op.Advise(&sink).map_err(|e| format!("cannot attach sink: {e}"))?;
            let result = op
                .DeleteItem(&item, None::<&IFileOperationProgressSink>)
                .and_then(|()| op.PerformOperations());
            let aborted = op.GetAnyOperationsAborted().unwrap_or(BOOL(0)).as_bool();
            let _ = op.Unadvise(cookie);
            let mut g = rec.lock().map_err(|_| "sink poisoned".to_string())?;
            g.report.perform_error = result.as_ref().err().map(|e| e.to_string());
            g.report.perform_hr = result.as_ref().err().map(|e| e.code().0);
            g.report.aborted = aborted;
            if strict {
                if g.report.refused_no_recycle {
                    return Err(format!(
                        "Windows would delete {} for good instead of recycling it",
                        path.display()
                    ));
                }
                if let Err(e) = &result {
                    return Err(failure_text(&path, e.code().0));
                }
                if aborted {
                    return Err("Windows aborted the operation".into());
                }
            }
        }
        let report = rec.lock().map_err(|_| "sink poisoned".to_string())?.report.clone();
        if strict {
            if let Some(p) = report.posts.iter().find(|p| p.hr_delete < 0) {
                return Err(failure_text(&path, p.hr_delete));
            }
        }
        Ok(report)
    })
}

/// `CMIC_MASK_FLAG_NO_UI`: the verb must not show a dialog (e.g. on a name conflict).
const CMIC_MASK_FLAG_NO_UI: u32 = 0x0000_0400;

/// True when a bin item deleted from `deleted_from` and shown as `display_name` is the file at
/// `original`. The comparison is of the full path, case-insensitive. Explorer's "hide file
/// extensions" may drop the extension from `display_name`, so the extension of the item's `$R`
/// bin file (`bin_path`) is tried when the display name lacks it.
fn matches_original(deleted_from: &str, display_name: &str, bin_path: &str, original: &Path) -> bool {
    let want = original.to_string_lossy().to_lowercase().replace('/', "\\");
    let dir = deleted_from.trim_end_matches(['\\', '/']);
    // Observed on Windows 11: for a bin item the "normal display" name is the full original
    // path, not just the file name. Keep only the last component either way.
    let display_name = display_name.rsplit(['\\', '/']).next().unwrap_or(display_name);
    let mut names = vec![display_name.to_string()];
    if let Some(ext) = Path::new(bin_path).extension().map(|e| e.to_string_lossy().to_string()) {
        let suffix = format!(".{ext}").to_lowercase();
        if !display_name.to_lowercase().ends_with(&suffix) {
            names.push(format!("{display_name}{suffix}"));
        }
    }
    names
        .iter()
        .any(|n| format!("{dir}\\{n}").to_lowercase().replace('/', "\\") == want)
}

fn bin_folder() -> Result<IShellItem, String> {
    // SAFETY: plain COM call.
    unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }
        .map_err(|e| format!("Couldn't read the Recycle Bin: {e}"))
}

/// Every item the Recycle Bin lists that has a file path, in one pass. Must run on an STA thread.
///
/// # Safety
/// COM objects returned stay on the calling thread.
unsafe fn list_bin() -> Result<Vec<(String, IShellItem)>, String> {
    let folder = bin_folder()?;
    let en: IEnumShellItems = folder
        .BindToHandler(None, &BHID_EnumItems)
        .map_err(|e| format!("Couldn't read the Recycle Bin: {e}"))?;
    let mut all = Vec::new();
    loop {
        let mut batch: [Option<IShellItem>; 1] = [None];
        let mut fetched = 0u32;
        let _ = en.Next(&mut batch, Some(&mut fetched));
        if fetched == 0 {
            return Ok(all);
        }
        if let Some(it) = batch[0].take() {
            if let Some(p) = item_path(&it, SIGDN_FILESYSPATH) {
                all.push((p, it));
            }
        }
    }
}

/// The bin item whose file path is `bin_path`, if the bin still lists it. A bin that can't be
/// listed is an error, never "not there". Must run on an STA thread.
///
/// # Safety
/// COM objects returned stay on the calling thread.
unsafe fn find_in_bin(bin_path: &str) -> Result<Option<IShellItem>, String> {
    Ok(list_bin()?.into_iter().find(|(p, _)| p.eq_ignore_ascii_case(bin_path)).map(|(_, it)| it))
}

/// True when the Recycle Bin still lists an item whose file path is `bin_path`. A bin that can't
/// be listed counts as "no".
pub fn in_bin(bin_path: &str) -> bool {
    let bin_path = bin_path.to_string();
    // SAFETY: COM objects stay on the STA thread and drop before CoUninitialize.
    on_sta(move || unsafe { find_in_bin(&bin_path).map(|i| i.is_some()) }).unwrap_or(false)
}

/// For each bin path, whether the Recycle Bin still lists it: one listing for all of them. A bin
/// that can't be listed is an error, never "not there".
/// Waits no longer than [`PUT_BACK_DEADLINE`]; a bin that doesn't answer in time is an error.
pub fn bin_lists(bin_paths: &[String]) -> Result<Vec<bool>, String> {
    let wanted = bin_paths.to_vec();
    within(PUT_BACK_DEADLINE, move || {
        // SAFETY: COM objects stay on the STA thread and drop before CoUninitialize.
        on_sta(move || unsafe {
            let listed: std::collections::HashSet<String> = list_bin()?.into_iter().map(|(p, _)| p.to_ascii_lowercase()).collect();
            Ok(wanted.iter().map(|p| listed.contains(&p.to_ascii_lowercase())).collect())
        })
    })
}

pub const BIN_NO_ANSWER: &str = "Couldn't read the Recycle Bin: Windows didn't answer.";

/// Runs `work` on a thread of its own and waits at most `deadline` for it. The thread is detached
/// when the wait runs out (it may be stuck inside Windows), never joined.
fn within<T: Send + 'static>(deadline: std::time::Duration, work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(deadline).unwrap_or_else(|_| Err(BIN_NO_ANSWER.to_string()))
}

/// `System.Recycle.DateDeleted` (fmtid 9B174B33-..., pid 3) of a bin item, in unix epoch ms.
fn deleted_ms(item2: &IShellItem2) -> Option<i64> {
    let key = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871),
        pid: 3,
    };
    // SAFETY: plain COM call on a live item.
    let ft = unsafe { item2.GetFileTime(&key) }.ok()?;
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    // FILETIME counts 100 ns from 1601; unix time from 1970 (116_444_736_000_000_000 ticks later).
    (ticks as i64).checked_sub(116_444_736_000_000_000).map(|t| t / 10_000)
}

/// How long before the removal was recorded its deletion may have happened (a big batch takes a
/// while), and how far after (clock jitter).
pub const DELETED_BEFORE_MS: i64 = 30 * 60 * 1000;
pub const DELETED_AFTER_MS: i64 = 2 * 60 * 1000;

/// Whether a deletion date fits a removal recorded at `near_ms`.
pub fn deletion_fits(deleted_ms: i64, near_ms: i64) -> bool {
    deleted_ms >= near_ms - DELETED_BEFORE_MS && deleted_ms <= near_ms + DELETED_AFTER_MS
}

/// What Seek says when the original path is taken. Restoring over it could lose it.
pub fn something_new_at(original: &Path) -> String {
    format!("Something new is at {}. Move it first.", original.display())
}

const NOT_IN_BIN: &str = "No longer in the Recycle Bin.";

/// How long a put back waits for the next item's answer before it gives up on that item and the
/// ones after it.
pub const PUT_BACK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

pub const PUT_BACK_STUCK: &str = "Windows didn't finish putting it back. Check the Recycle Bin and the original folder.";

/// Runs `work` on a thread of its own, which reports each of the `n` answers through the callback
/// as it has it, and collects them. Waits at most `deadline` for the next answer: when that passes,
/// the item in progress and every item not yet answered get [`PUT_BACK_STUCK`] and this returns.
///
/// The stuck thread is detached, never joined: the `undelete` verb can block on a name conflict
/// that appears between Seek's check and the verb (a Replace/Skip prompt that may not be seen), and
/// a put back must never hang the command because of that.
///
/// `work` also gets a cancel flag, set when the deadline passes. It must look at it before starting
/// each next item, so a stuck thread that wakes up later starts nothing new (see [`restore_each`]).
fn bounded<F>(n: usize, deadline: std::time::Duration, work: F) -> Vec<Result<(), String>>
where
    F: FnOnce(&mut dyn FnMut(usize, Result<(), String>), &AtomicBool) + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Result<(), String>)>();
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = cancel.clone();
    std::thread::spawn(move || {
        work(
            &mut |i, r| {
                let _ = tx.send((i, r));
            },
            &thread_cancel,
        )
    });
    let mut out: Vec<Option<Result<(), String>>> = vec![None; n];
    let mut got = 0;
    let mut ended = PUT_BACK_STUCK;
    while got < n {
        match rx.recv_timeout(deadline) {
            Ok((i, r)) => {
                if i < n && out[i].is_none() {
                    out[i] = Some(r);
                    got += 1;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                cancel.store(true, Ordering::SeqCst);
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                ended = "Windows stopped while putting it back. Check the Recycle Bin and the original folder.";
                break;
            }
        }
    }
    out.into_iter().map(|r| r.unwrap_or_else(|| Err(ended.to_string()))).collect()
}

/// Restores the item whose Recycle Bin file path is `bin_path` through the bin's own `undelete`
/// verb, then checks `original` exists again. Fails (without retrying) if the item is not in the
/// bin or Windows refuses. The item's deletion date is not checked; see `restore_near`.
pub fn restore(bin_path: &str, original: &Path) -> Result<(), String> {
    restore_many_checked(&[(bin_path.to_string(), original.to_path_buf(), None)], 0, PUT_BACK_DEADLINE).remove(0)
}

/// `restore`, and the bin item must also have been deleted within [`deletion_fits`] of `near_ms`
/// (the time the removal was recorded). An item whose date can't be read is refused. `owner` is
/// the window any prompt of Windows opens over (0 for none).
pub fn restore_near(bin_path: &str, original: &Path, near_ms: i64, owner: isize) -> Result<(), String> {
    restore_many_checked(&[(bin_path.to_string(), original.to_path_buf(), Some(near_ms))], owner, PUT_BACK_DEADLINE).remove(0)
}

/// `restore_near` for a batch: the bin is listed once, then each item is restored from that
/// listing. One answer per job, in order: (bin path, original path, time the removal was recorded).
pub fn restore_many(jobs: &[(String, PathBuf, i64)], owner: isize) -> Vec<Result<(), String>> {
    let jobs: Vec<_> = jobs.iter().map(|(b, o, t)| (b.clone(), o.clone(), Some(*t))).collect();
    restore_many_checked(&jobs, owner, PUT_BACK_DEADLINE)
}

/// One item to restore: bin path, original path, and the time the removal was recorded (if checked).
type Job = (String, PathBuf, Option<i64>);

pub const STILL_WAITING: &str = "Still waiting for Windows on this one. Check the Recycle Bin.";

/// Bin paths (lowercase) whose `undelete` verb is running right now, in any put back of this
/// process. A verb that outlives its deadline stays here until it returns, so asking again for the
/// same item never starts a second verb on it.
static IN_VERB: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct InVerb(String);

impl InVerb {
    fn enter(bin_path: &str) -> Option<InVerb> {
        let key = bin_path.to_ascii_lowercase();
        let mut held = IN_VERB.lock().unwrap_or_else(|e| e.into_inner());
        if held.contains(&key) {
            return None;
        }
        held.push(key.clone());
        Some(InVerb(key))
    }
}

impl Drop for InVerb {
    fn drop(&mut self) {
        let mut held = IN_VERB.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|k| k != &self.0);
    }
}

/// Runs `one` for each job in order and answers each. Checks `cancel` before each item (once the
/// deadline passed nothing new is started) and answers [`STILL_WAITING`] without running `one` for
/// a bin path that is still inside a verb.
fn restore_each(
    jobs: &[Job],
    cancel: &AtomicBool,
    answer: &mut dyn FnMut(usize, Result<(), String>),
    mut one: impl FnMut(&Job) -> Result<(), String>,
) {
    for (i, job) in jobs.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let Some(_in_verb) = InVerb::enter(&job.0) else {
            answer(i, Err(STILL_WAITING.to_string()));
            continue;
        };
        answer(i, one(job));
    }
}

fn restore_many_checked(jobs: &[Job], owner: isize, deadline: std::time::Duration) -> Vec<Result<(), String>> {
    let jobs = jobs.to_vec();
    bounded(jobs.len(), deadline, move |answer, cancel| {
        // COM objects stay on this thread and drop before `_com`.
        let _com = match Com::enter(COINIT(0)) {
            Ok(c) => c,
            Err(e) => {
                for i in 0..jobs.len() {
                    answer(i, Err(e.clone()));
                }
                return;
            }
        };
        // SAFETY: as above.
        match unsafe { list_bin() } {
            Err(e) => {
                for i in 0..jobs.len() {
                    answer(i, Err(e.clone()));
                }
            }
            Ok(items) => {
                let by_path: std::collections::HashMap<String, &IShellItem> =
                    items.iter().map(|(p, it)| (p.to_ascii_lowercase(), it)).collect();
                restore_each(&jobs, cancel, answer, |(bin_path, original, near)| {
                    match by_path.get(&bin_path.to_ascii_lowercase()) {
                        None => Err(NOT_IN_BIN.to_string()),
                        // SAFETY: the item is live on this thread.
                        Some(item) => unsafe { restore_item(item, bin_path, original, *near, owner) },
                    }
                });
            }
        }
    })
}

/// Checks that `item` is the removal of `original` (same folder and name, and with `near_ms` the
/// same time), then restores it.
///
/// # Safety
/// `item` must be live on the calling STA thread.
unsafe fn restore_item(item: &IShellItem, bin_path: &str, original: &Path, near_ms: Option<i64>, owner: isize) -> Result<(), String> {
    // Match on the full original path too, so a same-named file from another folder can
    // never be restored by mistake.
    let item2 = item
        .cast::<IShellItem2>()
        .map_err(|e| format!("cannot read the bin item's properties: {e}"))?;
    let key = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871),
        pid: 2, // System.Recycle.DeletedFrom
    };
    let dir = item2
        .GetString(&key)
        .ok()
        .and_then(pwstr_to_string)
        .ok_or_else(|| "the bin item does not say where it was deleted from".to_string())?;
    let display = item_path(item, SIGDN_NORMALDISPLAY).unwrap_or_default();
    if !matches_original(&dir, &display, bin_path, original) {
        return Err(format!(
            "bin item came from {dir} as {display}, which is not {}",
            original.display()
        ));
    }
    // The deletion date too: a same-path item from an older removal is another removal.
    if let Some(near) = near_ms {
        let when = deleted_ms(&item2).ok_or_else(|| {
            "Windows doesn't say when the item in the Recycle Bin was deleted, so it wasn't put back.".to_string()
        })?;
        if !deletion_fits(when, near) {
            return Err("The item in the Recycle Bin is from a different removal.".to_string());
        }
    }
    invoke_undelete(item, Some(original), owner)?;
    if original.exists() {
        Ok(())
    } else {
        Err(format!("restore ran but {} did not come back", original.display()))
    }
}

/// Runs the bin item's `undelete` verb. With `must_be_free`, the path is looked at once more
/// right before the verb runs, and anything there stops it.
///
/// # Safety
/// `item` must be live on the calling STA thread.
unsafe fn invoke_undelete(item: &IShellItem, must_be_free: Option<&Path>, owner: isize) -> Result<(), String> {
    let menu: IContextMenu = item
        .BindToHandler(None, &BHID_SFUIObject)
        .map_err(|e| format!("cannot get the item's menu: {e}"))?;
    let hmenu = CreatePopupMenu().map_err(|e| format!("cannot create a menu: {e}"))?;
    let q = menu.QueryContextMenu(hmenu, 0, 1, 0x7FFF, 0);
    let invoked = if q.is_err() {
        Err(format!("QueryContextMenu failed: {q:?}"))
    } else if let Some(original) = must_be_free.filter(|o| std::fs::symlink_metadata(o).is_ok()) {
        Err(something_new_at(original))
    } else {
        let info = CMINVOKECOMMANDINFO {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
            fMask: CMIC_MASK_FLAG_NO_UI,
            // Owned by Seek's window, so a prompt of Windows opens over it instead of nowhere.
            hwnd: HWND(owner as *mut core::ffi::c_void),
            lpVerb: PCSTR(c"undelete".as_ptr().cast()),
            ..Default::default()
        };
        menu.InvokeCommand(&info).map_err(|e| format!("undelete verb failed: {e}"))
    };
    let _ = DestroyMenu(hmenu);
    invoked
}

/// For the real spike test only: runs `undelete` on the bin item with no check of any kind, to
/// see what Windows does when the original path is taken.
#[cfg(feature = "spike")]
pub fn undelete_unchecked(bin_path: &str) -> Result<(), String> {
    let bin_path = bin_path.to_string();
    // SAFETY: COM objects stay on the STA thread and drop before CoUninitialize.
    on_sta(move || unsafe {
        let item = find_in_bin(&bin_path)?.ok_or_else(|| NOT_IN_BIN.to_string())?;
        invoke_undelete(&item, None, 0)
    })
}

/// What a delete for good had to leave: files a program holds open (or Windows refused), their
/// bytes, and the programs holding them (`Blender MCP (mcp-for-blender.exe)`), as far as Windows says.
#[derive(Debug, Default, PartialEq)]
pub struct LeftBehind {
    pub files: u64,
    pub bytes: u64,
    pub holders: Vec<String>,
}

/// Deletes `path` for good, never through a link: a link (a symlink or a junction) is removed
/// itself, never what it points to. A file a program holds open stays and everything else goes:
/// `Ok(None)` when it is all gone, `Ok(Some)` for what stayed. `Err` only when nothing was there or
/// a lone file couldn't be deleted.
pub fn delete_for_good(path: &Path) -> Result<Option<LeftBehind>, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| "It was gone already".to_string())?;
    let mut stuck = Vec::new();
    clear(path, &meta, &mut stuck);
    if stuck.is_empty() && std::fs::symlink_metadata(path).is_err() {
        return Ok(None);
    }
    if !meta.is_dir() {
        return Err(match holders(&stuck).first() {
            Some(who) => format!("{who} is using it"),
            None => "Windows refused to delete it".into(),
        });
    }
    let bytes = stuck.iter().filter_map(|p| std::fs::symlink_metadata(p).ok()).map(|m| m.len()).sum();
    Ok(Some(LeftBehind { files: stuck.len() as u64, bytes, holders: holders(&stuck) }))
}

/// `delete_for_good` for the elevated process: a folder goes only through std's `remove_dir_all`,
/// which works on handles, so nothing can be swapped for a link under it. It stops at the first file
/// it can't delete; that file and what follows it stay, and `Err` says so.
pub fn delete_strict(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| "It was gone already".to_string())?;
    let is_dir = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x10 != 0;
    let gone = if is_dir { std::fs::remove_dir_all(path) } else { remove_one(path, &meta) };
    match gone {
        Ok(()) => Ok(()),
        Err(_) if std::fs::symlink_metadata(path).is_err() => Ok(()),
        Err(e) if is_dir => Err(format!("Windows refused to delete part of it ({e}); what it could delete is gone and the rest stayed")),
        Err(e) => Err(format!("Windows refused to delete it ({e})")),
    }
}

/// Deletes one file, a read-only one too.
fn remove_one(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|_| {
        let mut perm = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(path, perm).and_then(|_| std::fs::remove_file(path))
    })
}

/// Deletes what is at `path`, collecting the files that wouldn't go. A folder first goes through
/// std's `remove_dir_all`, which works on handles and never follows a junction or symlink. It stops
/// at the first file it can't delete; only then is the folder gone into, entry by entry, so one
/// file in use doesn't keep the rest. A link is removed itself, never followed.
fn clear(path: &Path, meta: &std::fs::Metadata, stuck: &mut Vec<PathBuf>) {
    use std::os::windows::fs::MetadataExt;
    let attrs = meta.file_attributes();
    let (is_dir, link) = (attrs & 0x10 != 0, attrs & 0x400 != 0);
    if is_dir && link {
        let _ = std::fs::remove_dir(path); // the link only
    } else if is_dir {
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            if let Ok(m) = std::fs::symlink_metadata(entry.path()) {
                clear(&entry.path(), &m, stuck);
            }
        }
        let _ = std::fs::remove_dir(path); // stays while something inside does
    } else if remove_one(path, meta).is_err() && std::fs::symlink_metadata(path).is_ok() {
        stuck.push(path.to_path_buf());
    }
}

/// The programs holding these files open, from Windows' Restart Manager (the first 64 files).
fn holders(files: &[PathBuf]) -> Vec<String> {
    use windows::Win32::System::RestartManager::{RmEndSession, RmGetList, RmRegisterResources, RmStartSession, RM_PROCESS_INFO};
    if files.is_empty() {
        return Vec::new();
    }
    let wide: Vec<Vec<u16>> = files.iter().take(64).map(|p| wide(p)).collect();
    let names: Vec<PCWSTR> = wide.iter().map(|w| PCWSTR(w.as_ptr())).collect();
    let mut session = 0u32;
    let mut key = [0u16; 33];
    // SAFETY: valid out pointers and buffers; the session is ended below.
    unsafe {
        if RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())).0 != 0 {
            return Vec::new();
        }
        let mut found = Vec::new();
        if RmRegisterResources(session, Some(&names), None, None).0 == 0 {
            let mut list = vec![RM_PROCESS_INFO::default(); 16];
            let (mut needed, mut count, mut reasons) = (0u32, list.len() as u32, 0u32);
            if RmGetList(session, &mut needed, &mut count, Some(list.as_mut_ptr()), &mut reasons).0 == 0 {
                for p in &list[..count as usize] {
                    let app = String::from_utf16_lossy(&p.strAppName[..p.strAppName.iter().position(|&c| c == 0).unwrap_or(256)]);
                    let exe = exe_name(p.Process.dwProcessId);
                    let name = match exe {
                        Some(e) if !app.is_empty() && !app.eq_ignore_ascii_case(&e) => format!("{app} ({e})"),
                        Some(e) => e,
                        None => app,
                    };
                    if !name.is_empty() && !found.contains(&name) {
                        found.push(name);
                    }
                }
            }
        }
        let _ = RmEndSession(session);
        found
    }
}

/// `mcp-for-blender.exe` for a running process, if Windows lets us ask.
fn exe_name(pid: u32) -> Option<String> {
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the handle is closed below; the buffer and length are valid.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ok.then(|| Path::new(&String::from_utf16_lossy(&buf[..len as usize])).file_name().map(|n| n.to_string_lossy().into_owned()))?
    }
}

/// What a Recycle Bin `$I` file says about its `$R` item: the original path, its size and when it
/// was deleted (unix epoch ms). Both the Vista (v1, fixed 260-char path) and Windows 10+ (v2) forms.
pub fn read_bin_info(info: &[u8]) -> Option<(String, u64, i64)> {
    let u64_at = |o: usize| info.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    let version = u64_at(0)?;
    let size = u64_at(8)?;
    let ticks = u64_at(16)? as i64;
    let (start, chars) = match version {
        1 => (24, 260),
        2 => (28, u32::from_le_bytes(info.get(24..28)?.try_into().ok()?) as usize),
        _ => return None,
    };
    let units: Vec<u16> = info.get(start..start + chars * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    let deleted = ticks.checked_sub(116_444_736_000_000_000)? / 10_000;
    Some((String::from_utf16(&units).ok()?, size, deleted))
}

/// Deletes the bin item `bin_path` (`...\$Recycle.Bin\<sid>\$R...`) and its `$I` record for good,
/// only when the record says it is `original` of `size` bytes, deleted close to `near_ms`.
pub fn purge_recorded(bin_path: &Path, original: &str, size: u64, near_ms: i64) -> Result<(), String> {
    if !bin_at_drive_root(bin_path) {
        return Err("That is not an item of the Recycle Bin.".into());
    }
    purge_at(bin_path, original, size, near_ms)
}

/// True when `bin_path` is `X:\$Recycle.Bin\<sid>\<item>`: the bin folder right at a drive root.
pub fn bin_at_drive_root(bin_path: &Path) -> bool {
    let root = bin_path.parent().and_then(Path::parent).and_then(Path::parent);
    root.is_some_and(|r| r.parent().is_none() && r.to_string_lossy().len() <= 3)
}

/// `purge_recorded` without the drive-root check (tests build a bin in a temp folder).
pub(crate) fn purge_at(bin_path: &Path, original: &str, size: u64, near_ms: i64) -> Result<(), String> {
    let name = bin_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let in_bin = bin_path.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|n| n.eq_ignore_ascii_case("$recycle.bin"));
    let plain = !bin_path.to_string_lossy().split(['\\', '/']).any(|s| s == ".." || s == ".");
    let Some(rest) = name.strip_prefix("$R").filter(|_| in_bin && plain) else {
        return Err("That is not an item of the Recycle Bin.".into());
    };
    let info = bin_path.with_file_name(format!("$I{rest}"));
    let present = |p: &Path| std::fs::symlink_metadata(p).is_ok();
    let Ok(bytes) = std::fs::read(&info) else {
        // No record: emptied already (by the user or Windows) unless the item itself is still there.
        return if present(bin_path) { Err(NOT_IN_BIN.to_string()) } else { Ok(()) };
    };
    let (orig, recorded, deleted) = read_bin_info(&bytes).ok_or("The Recycle Bin's record of it couldn't be read, so it stayed.")?;
    if !orig.eq_ignore_ascii_case(original) || recorded != size || !deletion_fits(deleted, near_ms) {
        return Err("The Recycle Bin's record of it doesn't match what Seek moved, so it stayed.".into());
    }
    if present(bin_path) && delete_for_good(bin_path)?.is_some() {
        return Err("Part of it is in use, so it stays in the Recycle Bin for now".into());
    }
    let _ = std::fs::remove_file(&info);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn deleting_for_good_goes_past_a_file_in_use_and_names_who_holds_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        for f in ["a\\1.bin", "a\\2.bin", "b\\held.bin", "b\\3.bin", "z\\4.bin"] {
            let p = cache.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"12345").unwrap();
        }
        // Held with no sharing at all, as a running program holds its own files.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(cache.join("b\\held.bin")).unwrap();
        let left = super::delete_for_good(&cache).unwrap().expect("one file stays");
        assert_eq!((left.files, left.bytes), (1, 5));
        assert!(cache.join("b\\held.bin").exists());
        for gone in ["a", "b\\3.bin", "z"] {
            assert!(!cache.join(gone).exists(), "{gone} went although a file before it was in use");
        }
        let me = std::env::current_exe().unwrap().file_stem().unwrap().to_string_lossy().to_lowercase();
        assert!(left.holders.iter().any(|h| h.to_lowercase().contains(&me)), "{:?} should name {me}", left.holders);
        drop(held);
        assert!(super::delete_for_good(&cache).unwrap().is_none(), "once it is closed the rest goes");
        assert!(!cache.exists());
    }

    use crate::paths::is_plain_drive_path;
    use super::{bounded, failure_text, matches_original, recycle_one, restore_each, Job, PUT_BACK_STUCK, STILL_WAITING};
    use std::path::{Path, PathBuf};

    #[test]
    fn a_put_back_that_blocks_returns_within_the_deadline_and_says_so_for_the_rest() {
        let started = std::time::Instant::now();
        let out = bounded(4, std::time::Duration::from_millis(300), |answer, _cancel| {
            answer(0, Ok(()));
            answer(1, Err("No longer in the Recycle Bin.".into()));
            // Item 2 blocks (a verb waiting on a prompt); item 3 is never started.
            std::thread::sleep(std::time::Duration::from_secs(20));
            answer(2, Ok(()));
        });
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        assert_eq!(out[0], Ok(()));
        assert_eq!(out[1], Err("No longer in the Recycle Bin.".to_string()));
        assert_eq!(out[2], Err(PUT_BACK_STUCK.to_string()));
        assert_eq!(out[3], Err(PUT_BACK_STUCK.to_string()));
    }

    fn jobs(paths: &[&str]) -> Vec<Job> {
        paths.iter().map(|p| (p.to_string(), PathBuf::from("C:/x/f.txt"), None)).collect()
    }

    #[test]
    fn a_bin_listing_that_never_answers_gives_up_with_a_plain_reason() {
        let started = std::time::Instant::now();
        let out: Result<u8, String> = super::within(std::time::Duration::from_millis(150), || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            Ok(1)
        });
        assert_eq!(out, Err("Couldn't read the Recycle Bin: Windows didn't answer.".to_string()));
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(super::within(std::time::Duration::from_secs(5), || Ok::<_, String>(7)), Ok(7));
    }

    #[test]
    fn after_the_deadline_the_put_back_thread_starts_no_new_item() {
        let started = std::sync::Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
        let seen = started.clone();
        let list = jobs(&["bin-after-1", "bin-after-2", "bin-after-3"]);
        let out = bounded(3, std::time::Duration::from_millis(150), move |answer, cancel| {
            let mut n = 0;
            restore_each(&list, cancel, answer, |_| {
                seen.lock().unwrap().push(n);
                n += 1;
                // item 1 is the stuck one: it outlives the deadline
                if n == 2 {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                }
                Ok(())
            });
        });
        assert_eq!(out[0], Ok(()));
        assert_eq!(out[1], Err(PUT_BACK_STUCK.to_string()));
        assert_eq!(out[2], Err(PUT_BACK_STUCK.to_string()));
        std::thread::sleep(std::time::Duration::from_millis(1000));
        assert_eq!(*started.lock().unwrap(), vec![0, 1], "item 2 must never start");
    }

    #[test]
    fn a_retry_of_a_bin_path_still_inside_the_verb_starts_no_verb() {
        let verbs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = verbs.clone();
        let list = jobs(&["bin-retry-stuck"]);
        let out = bounded(1, std::time::Duration::from_millis(100), move |answer, cancel| {
            restore_each(&list, cancel, answer, |_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(800));
                Ok(())
            });
        });
        assert_eq!(out[0], Err(PUT_BACK_STUCK.to_string()));
        // the first verb is still blocked; asking again for the same item (any spelling of the case)
        let again = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = again.clone();
        let list = jobs(&["BIN-RETRY-STUCK"]);
        let out = bounded(1, std::time::Duration::from_secs(5), move |answer, cancel| {
            restore_each(&list, cancel, answer, |_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            });
        });
        assert_eq!(out[0], Err(STILL_WAITING.to_string()));
        assert_eq!(STILL_WAITING, "Still waiting for Windows on this one. Check the Recycle Bin.");
        assert_eq!(again.load(std::sync::atomic::Ordering::SeqCst), 0, "no verb may start");
        // once the first one has ended, the path is free again
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let counted = again.clone();
        let list = jobs(&["bin-retry-stuck"]);
        let out = bounded(1, std::time::Duration::from_secs(5), move |answer, cancel| {
            restore_each(&list, cancel, answer, |_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            });
        });
        assert_eq!(out[0], Ok(()));
        assert_eq!(again.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_put_back_that_finishes_gets_every_answer_in_order() {
        let out = bounded(3, std::time::Duration::from_secs(5), |answer, _cancel| {
            for i in 0..3 {
                answer(i, if i == 1 { Err("x".into()) } else { Ok(()) });
            }
        });
        assert_eq!(out, vec![Ok(()), Err("x".to_string()), Ok(())]);
    }

    #[test]
    fn recycle_one_refuses_odd_paths_before_resolving_them() {
        for bad in [
            "relative.txt",
            r"..\x.txt",
            r"C:x.txt",
            r"\\server\share\f.txt",
            r"\\?\C:\f.txt",
            r"\\localhost\C$\f.txt",
            "::{645FF040-5081-101B-9F08-00AA002F954E}",
            "shell:RecycleBinFolder",
            "",
        ] {
            assert!(!is_plain_drive_path(Path::new(bad)), "{bad}");
            assert!(recycle_one(Path::new(bad)).is_err(), "{bad}");
        }
        assert!(is_plain_drive_path(Path::new(r"C:\a\b.txt")));
        assert!(is_plain_drive_path(Path::new("d:/a/b.txt")));
    }

    #[test]
    fn stream_names_and_dot_segments_are_not_plain_paths() {
        for bad in [
            r"C:\x\Foo::$INDEX_ALLOCATION",
            r"D:\x\a.iso:s",
            r"C:\x\.\y",
            r"C:\x\..\y",
            "C:/x/../y",
            r"C:\x\y\..",
            r"C:\x\...",
            r"C:\x\foo.",
            r"C:\x\foo ",
            r"C:\x\foo.\bar",
        ] {
            assert!(!is_plain_drive_path(Path::new(bad)), "{bad}");
            assert!(recycle_one(Path::new(bad)).is_err(), "{bad}");
        }
        for fine in [r"C:\x\.hidden\a..b.txt", r"C:\x\.config", r"C:\x\a..b", r"C:\x\a.b"] {
            assert!(is_plain_drive_path(Path::new(fine)), "{fine}");
            assert!(!crate::paths::has_odd_spelling(Path::new(fine)), "{fine}");
        }
    }

    #[test]
    fn failure_text_names_the_file_and_says_in_use() {
        let t = failure_text(Path::new(r"C:\x\locked.bin"), 0x8007_0020_u32 as i32);
        assert!(t.contains("locked.bin") && t.contains("in use"), "{t}");
        let t = failure_text(Path::new(r"C:\x\locked.bin"), 0x8027_0027_u32 as i32);
        assert!(t.contains("in use"), "{t}");
        for hr in [0x8007_0020_u32, 0x8027_0027, 0x8007_0005, 0x8027_0021, 0x8027_0000] {
            let t = failure_text(Path::new(r"C:\x\f.bin"), hr as i32);
            assert!(!t.contains("left in place") && !t.ends_with('.'), "cause only: {t}");
        }
    }

    fn post(hr: i32, loc: Option<&str>) -> super::PostRecord {
        super::PostRecord {
            flags: 0x282,
            hr_delete: hr,
            new_path: loc.map(str::to_string),
            new_parsing_name: None,
            new_item_missing: loc.is_none(),
        }
    }

    fn report(posts: Vec<super::PostRecord>) -> super::RecycleReport {
        super::RecycleReport {
            posts,
            ..Default::default()
        }
    }

    #[test]
    fn a_result_needs_every_success_post_to_name_a_bin_location() {
        const OK: i32 = 0x0027_0008;
        let bin = r"C:\$Recycle.Bin\S-1\$RAAAAAA.txt";
        assert_eq!(report(vec![post(OK, Some(bin))]).confirmed_location(), Ok(bin));
        assert_eq!(report(vec![post(OK, Some(bin)), post(OK, Some(bin))]).confirmed_location(), Ok(bin));
        // No posts at all, a missing location, one missing among good ones, or a location
        // outside the bin: all refused.
        assert!(report(vec![]).confirmed_location().is_err());
        assert!(report(vec![post(OK, None)]).confirmed_location().is_err());
        assert!(report(vec![post(OK, Some(bin)), post(OK, None)]).confirmed_location().is_err());
        assert!(report(vec![post(OK, None), post(OK, Some(bin))]).confirmed_location().is_err());
        assert!(report(vec![post(OK, Some(r"C:\Users\a\x.txt"))]).confirmed_location().is_err());
        // A failed post alone confirms nothing.
        assert!(report(vec![post(0x8000_4004_u32 as i32, None)]).confirmed_location().is_err());
    }

    const BIN: &str = r"C:\$Recycle.Bin\S-1\$RAB12CD.txt";

    #[test]
    fn full_path_matches_ignoring_case() {
        assert!(matches_original(r"C:\Users\A\Docs", "Report.TXT", BIN, Path::new(r"c:\users\a\docs\report.txt")));
    }

    #[test]
    fn same_name_from_another_folder_is_refused() {
        assert!(!matches_original(r"C:\Users\A\Other", "report.txt", BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
    }

    #[test]
    fn extensionless_display_name_matches_through_the_bin_extension() {
        assert!(matches_original(r"C:\Users\A\Docs", "report", BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
    }

    #[test]
    fn extensionless_display_name_does_not_match_a_different_file() {
        assert!(!matches_original(r"C:\Users\A\Docs", "report", BIN, Path::new(r"C:\Users\A\Docs\other.txt")));
        assert!(!matches_original(r"C:\Users\A\Other", "report", BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
    }

    #[test]
    fn display_name_that_is_the_full_path_is_reduced_to_its_file_name() {
        // What Windows 11 really returns for a bin item's normal display name.
        let shown = r"C:\Users\A\Docs\report.txt";
        assert!(matches_original(r"C:\Users\A\Docs", shown, BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
        assert!(!matches_original(r"C:\Users\A\Other", shown, BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
    }

    #[test]
    fn trailing_separator_on_the_folder_is_fine() {
        assert!(matches_original("C:\\Users\\A\\Docs\\", "report.txt", BIN, Path::new(r"C:\Users\A\Docs\report.txt")));
    }
}
