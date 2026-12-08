//! Running an app's own uninstaller, and knowing when it is done.
//!
//! What runs is decided here and from the registry only: [`Uninstalls::start`] takes the
//! [`FoundApp`] that `found_by_id` built, never a command, path or argument from the window. An
//! MSI product is always `<Windows folder>\System32\msiexec.exe /x{GUID}`, built by Seek; the
//! registry's other arguments are dropped. An `.exe` runs with exactly the registered path and
//! arguments.
//!
//! The program is started through the [`Launcher`] trait. Tests give it a fake, so no test ever
//! starts a program. The one real launcher, [`ShellLauncher`], is made only in the Tauri command.
//!
//! "Finished" means the process ended and the app's registry entry is gone. Many uninstallers
//! start a temporary copy of themselves and exit, so after the process ends the entry is read
//! again once a second for up to five minutes ([`GIVE_UP_MS`]) before the answer is "unresolved".
//! The clock and the entry reader are injected, so the tests don't sleep.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use serde::Serialize;

use super::{is_guid, is_never_run, parse_app_id, FoundApp, UninstallCommand};
use crate::claims::{self, is_abs};
use crate::model::AppRow;

/// How often the registry entry is read again once the process has ended.
pub const RECHECK_MS: u64 = 1000;
/// How long after the process ended Seek keeps looking for the entry to go.
pub const GIVE_UP_MS: u64 = 5 * 60 * 1000;

pub const NOT_LISTED: &str = "Seek can't find that app in the list of installed apps any more.";
pub const NO_COMMAND: &str = "Seek can't start this app's uninstaller.";
pub const ALREADY_RUNNING: &str = "An uninstaller is already running. Wait for it to finish first.";
pub const NO_PERMISSION: &str = "Windows didn't get permission to run the uninstaller.";
pub const STILL_LISTED: &str = "Windows still lists this app as installed. Seek lists what's left once it's gone.";
pub const NOT_STARTED: &str = "Seek hasn't started an uninstaller for that app.";

// ---- the phase ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UninstallPhase {
    Running,
    Finished,
    Unresolved,
}

/// What the two facts say, before any waiting: finished needs the process ended and the entry
/// gone. A process that ended with its entry still there is still `Running`; only the waiting
/// (see [`Watch`]) turns that into `Unresolved`.
pub fn is_finished(process_ended: bool, entry_present: bool) -> UninstallPhase {
    if process_ended && !entry_present {
        UninstallPhase::Finished
    } else {
        UninstallPhase::Running
    }
}

/// Follows one uninstall. Pure: the time and the entry reader come in with each question.
#[derive(Debug, Default)]
pub struct Watch {
    ended_at: Option<u64>,
    last_read: Option<u64>,
    entry_present: bool,
    finished: bool,
}

impl Watch {
    /// The phase at `now_ms`. `read_entry` says whether the registry entry is still there; it is
    /// called at most once per [`RECHECK_MS`], and once more when the wait runs out.
    pub fn phase(&mut self, process_ended: bool, now_ms: u64, read_entry: &mut dyn FnMut() -> bool) -> UninstallPhase {
        if self.finished {
            return UninstallPhase::Finished;
        }
        if !process_ended {
            return UninstallPhase::Running;
        }
        let ended_at = *self.ended_at.get_or_insert(now_ms);
        let waited = now_ms.saturating_sub(ended_at);
        let due = self.last_read.is_none_or(|t| now_ms.saturating_sub(t) >= RECHECK_MS);
        if due || waited >= GIVE_UP_MS {
            self.last_read = Some(now_ms);
            self.entry_present = read_entry();
        }
        match is_finished(true, self.entry_present) {
            UninstallPhase::Finished => {
                self.finished = true;
                UninstallPhase::Finished
            }
            _ if waited >= GIVE_UP_MS => UninstallPhase::Unresolved,
            other => other,
        }
    }
}

// ---- what to run ----------------------------------------------------------------------------------

/// A program and its arguments as one string, as `ShellExecuteExW` takes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRequest {
    pub program: String,
    pub args: String,
}

/// What to start for `cmd`. MSI is built here from the product code alone, with the Windows
/// folder as Windows spells it; an `.exe` is exactly what the registry said.
pub fn launch_request(cmd: &UninstallCommand, windows_dir: &str) -> Result<LaunchRequest, String> {
    match cmd {
        UninstallCommand::Msi { guid } => {
            if !is_guid(guid) || windows_dir.trim().is_empty() {
                return Err(NO_COMMAND.to_string());
            }
            Ok(LaunchRequest { program: format!(r"{}\System32\msiexec.exe", windows_dir.trim_end_matches('\\')), args: format!("/x{guid}") })
        }
        // Checked again here: whatever built the command, only an absolute `.exe` is run.
        UninstallCommand::Exe { path, args } if is_local_exe(path) => Ok(LaunchRequest { program: path.clone(), args: args.clone() }),
        UninstallCommand::Exe { .. } => Err(NO_COMMAND.to_string()),
    }
}

/// An absolute `.exe` on a drive letter: not a network share (`\\server\...`), not a device or
/// verbatim spelling (`\\?\`, `\\.\`), and not a shell or script host the parser never runs.
fn is_local_exe(path: &str) -> bool {
    is_abs(path) && !path.starts_with(r"\\") && path.to_ascii_lowercase().ends_with(".exe") && !is_never_run(path)
}

/// A started program that can be waited for.
pub trait ProcessWait: Send {
    /// Blocks until the program has ended, then lets go of it.
    fn wait(self: Box<Self>);
}

/// Starts an uninstall command. Tests use a fake; [`ShellLauncher`] is the real one.
pub trait Launcher: Send + Sync {
    fn launch(&self, cmd: &UninstallCommand) -> Result<Box<dyn ProcessWait>, String>;
}

/// The launcher that really starts programs. Made only by the Tauri command.
pub struct ShellLauncher;

impl Launcher for ShellLauncher {
    fn launch(&self, cmd: &UninstallCommand) -> Result<Box<dyn ProcessWait>, String> {
        run_uninstaller(cmd).map(|h| Box::new(h) as Box<dyn ProcessWait>)
    }
}

impl ProcessWait for UninstallHandle {
    fn wait(self: Box<Self>) {
        self.wait_for_exit();
    }
}

// ---- the manager ----------------------------------------------------------------------------------------

/// Milliseconds on a clock that only moves forward.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;
/// Whether the registry entry behind an app id is still there.
pub type EntryReader = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct Slot {
    app: AppRow,
    ended: Arc<AtomicBool>,
    watch: Watch,
    /// Only the tests join it.
    #[cfg_attr(not(test), allow(dead_code))]
    waiter: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<String, Slot>,
    /// A start is between "no other uninstaller runs" and "this one is recorded".
    launching: bool,
}

/// Puts `launching` back whichever way a start ends.
struct Launching<'a>(&'a Mutex<Inner>);

impl Drop for Launching<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).launching = false;
    }
}

/// Sets the flag when dropped, so a waiter that panics still counts as ended.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Every uninstall this run of the app has started, by app id. Kept in the app's managed state,
/// so it outlives the window being hidden. One runs at a time.
pub struct Uninstalls {
    inner: Mutex<Inner>,
    clock: Clock,
    entry_present: EntryReader,
}

impl Default for Uninstalls {
    fn default() -> Self {
        let epoch = std::time::Instant::now();
        Uninstalls::with(Arc::new(move || epoch.elapsed().as_millis() as u64), Arc::new(entry_present))
    }
}

impl Uninstalls {
    pub fn with(clock: Clock, entry_present: EntryReader) -> Uninstalls {
        Uninstalls { inner: Mutex::new(Inner::default()), clock, entry_present }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts the uninstaller of `found`, which must be what `found_by_id` gave (so its command
    /// comes from the registry). Refused when there is no such app or command, or when another
    /// uninstaller is still running. No lock is held while the program starts (an admin prompt can
    /// take a while) or while it is waited for.
    pub fn start(&self, launcher: &dyn Launcher, found: Option<FoundApp>) -> Result<(), String> {
        let found = found.ok_or(NOT_LISTED)?;
        let cmd = found.command.clone().ok_or(NO_COMMAND)?;
        {
            let mut g = self.lock();
            // Running by the watch, not by our process: a temp-copy uninstaller ends the process
            // at once and goes on, and a reopened sheet must not start the same app twice.
            let now = (self.clock)();
            let entry_present = &self.entry_present;
            let busy = g.slots.iter_mut().any(|(id, s)| {
                let ended = s.ended.load(Ordering::SeqCst);
                s.watch.phase(ended, now, &mut || entry_present(id)) == UninstallPhase::Running
            });
            if g.launching || busy {
                return Err(ALREADY_RUNNING.to_string());
            }
            g.launching = true;
        }
        let _launching = Launching(&self.inner);
        let waiter = launcher.launch(&cmd)?;
        let ended = Arc::new(AtomicBool::new(false));
        let flag = SetOnDrop(ended.clone());
        let thread = std::thread::Builder::new()
            .name("seek-uninstall-wait".into())
            .spawn(move || {
                let _flag = flag;
                waiter.wait();
            })
            .ok();
        if thread.is_none() {
            // The program is running but can't be watched: the registry entry decides alone.
            ended.store(true, Ordering::SeqCst);
        }
        let id = found.row.id.clone();
        self.lock().slots.insert(id, Slot { app: found.row, ended, watch: Watch::default(), waiter: thread });
        Ok(())
    }

    /// Where the uninstall of `app_id` stands.
    pub fn state(&self, app_id: &str) -> Result<UninstallPhase, String> {
        let now = (self.clock)();
        let mut g = self.lock();
        let slot = g.slots.get_mut(app_id).ok_or(NOT_STARTED)?;
        let ended = slot.ended.load(Ordering::SeqCst);
        Ok(slot.watch.phase(ended, now, &mut || (self.entry_present)(app_id)))
    }

    /// The app to list leftovers for, only once Windows no longer lists it: while its registry
    /// entry is there it is still installed (or its uninstaller has not finished), and what it
    /// "left" would be what it is using.
    pub fn leftovers_for(&self, app_id: &str) -> Result<AppRow, String> {
        let app = self.app(app_id).ok_or(NOT_STARTED)?;
        if (self.entry_present)(app_id) {
            return Err(STILL_LISTED.to_string());
        }
        Ok(app)
    }

    /// The app as it was listed when its uninstaller was started (the registry no longer has it
    /// once the uninstaller is done).
    pub fn app(&self, app_id: &str) -> Option<AppRow> {
        self.lock().slots.get(app_id).map(|s| s.app.clone())
    }

    /// Tests only: waits until the thread that watches the process has finished.
    #[cfg(test)]
    pub(crate) fn join_waiter(&self, app_id: &str) {
        let handle = self.lock().slots.get_mut(app_id).and_then(|s| s.waiter.take());
        if let Some(h) = handle {
            h.join().unwrap();
        }
    }
}

/// True if the registry still has the entry behind this app id. A malformed id has none.
pub fn entry_present(app_id: &str) -> bool {
    parse_app_id(app_id).is_some_and(|(hive, view, key)| claims::read_uninstall_entry(hive, view, key).is_some())
}

#[cfg(test)]
mod tests;

// ---- the real launch ------------------------------------------------------------------------------------

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, HWND};
use windows::Win32::System::Com::COINIT_DISABLE_OLE1DDE;

use crate::paths::{Com, OwnedHandle};
use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessId, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

/// A started process. Dropping it closes the handle.
pub struct Process(OwnedHandle);

impl Process {
    pub fn id(&self) -> u32 {
        // SAFETY: the handle is live until `self` is dropped.
        unsafe { GetProcessId(self.0 .0) }
    }

    /// Blocks until the process has ended, with no timeout. Its exit code, or `None` if unreadable.
    pub fn wait_for_exit(&self) -> Option<u32> {
        let mut code = 0u32;
        // SAFETY: the handle is live until `self` is dropped; `code` is a valid out pointer.
        unsafe {
            WaitForSingleObject(self.0 .0, INFINITE);
            GetExitCodeProcess(self.0 .0, &mut code).ok()?;
        }
        Some(code)
    }
}

/// A started uninstaller. `None` when Windows started the program without giving a process (the
/// registry entry then decides alone).
pub struct UninstallHandle(Option<Process>);

impl UninstallHandle {
    /// Blocks until the process has ended.
    pub fn wait_for_exit(self) {
        if let Some(p) = self.0 {
            p.wait_for_exit();
        }
    }
}

/// Why `ShellExecuteExW` refused.
pub enum ExecError {
    /// The user said no at the UAC prompt.
    Declined,
    ElevationRequired,
    Failed(String),
}

/// One `ShellExecuteExW` call: keep the process handle, show no Windows error box (Seek says what
/// went wrong itself), and don't return before the start has been dealt with.
pub struct Exec<'a> {
    pub program: &'a str,
    pub args: &'a str,
    /// The folder to start in; `None` for the program's own folder, or none for a bare name.
    pub dir: Option<&'a str>,
    /// Ask for administrator rights (the `runas` verb).
    pub admin: bool,
    /// A normal window, or none at all.
    pub visible: bool,
    /// The window a UAC prompt opens in front of (0: none).
    pub owner: isize,
}

pub const LAUNCH_MASK: u32 = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;

/// The folder the program is in, which is where it is started: uninstallers look for their own files
/// next to themselves. `None` for a bare name.
pub fn launch_dir(program: &str) -> Option<String> {
    let parent = std::path::Path::new(program).parent()?.to_str()?;
    (!parent.is_empty()).then(|| parent.to_string())
}

impl Exec<'_> {
    /// Runs it on this thread, in a COM apartment as ShellExecute asks (a failed apartment is not
    /// fatal; the launch is still tried without one). `Ok(None)`: started, but Windows gave no process.
    pub fn run(&self) -> Result<Option<Process>, ExecError> {
        let _com = Com::enter(COINIT_DISABLE_OLE1DDE).ok();
        let file = HSTRING::from(self.program);
        let args = HSTRING::from(self.args);
        let verb = HSTRING::from("runas");
        let dir = self.dir.map(HSTRING::from);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: LAUNCH_MASK,
            hwnd: HWND(self.owner as *mut _),
            lpVerb: if self.admin { PCWSTR(verb.as_ptr()) } else { PCWSTR::null() },
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: if self.args.is_empty() { PCWSTR::null() } else { PCWSTR(args.as_ptr()) },
            lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: if self.visible { SW_SHOWNORMAL.0 } else { SW_HIDE.0 },
            ..Default::default()
        };
        // SAFETY: `info` is fully set up and the strings it points to outlive the call.
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| match e.code() {
            c if c == ERROR_CANCELLED.to_hresult() => ExecError::Declined,
            c if c == ERROR_ELEVATION_REQUIRED.to_hresult() => ExecError::ElevationRequired,
            _ => ExecError::Failed(e.message().trim().to_string()),
        })?;
        Ok((!info.hProcess.is_invalid()).then(|| Process(OwnedHandle(info.hProcess))))
    }
}

/// Starts the uninstaller visibly, with its process handle kept so it can be waited for. If
/// Windows says elevation is required, once more with the `runas` verb. Never called by a test.
pub fn run_uninstaller(cmd: &UninstallCommand) -> Result<UninstallHandle, String> {
    let windows_dir = crate::protect::windows_dir().ok_or("Seek can't find the Windows folder.")?;
    let req = launch_request(cmd, &windows_dir)?;
    // A thread of its own, so the apartment it enters is not the caller's.
    std::thread::spawn(move || {
        let dir = launch_dir(&req.program);
        let exec = Exec { program: &req.program, args: &req.args, dir: dir.as_deref(), admin: false, visible: true, owner: 0 };
        exec.run()
            .or_else(|e| if matches!(e, ExecError::ElevationRequired) { Exec { admin: true, ..exec }.run() } else { Err(e) })
            .map(UninstallHandle)
            .map_err(|e| match e {
                ExecError::Declined => NO_PERMISSION.to_string(),
                ExecError::ElevationRequired => "Windows couldn't start the uninstaller (it needs administrator rights).".to_string(),
                ExecError::Failed(m) => format!("Windows couldn't start the uninstaller ({m})."),
            })
    })
    .join()
    .map_err(|_| "Seek couldn't start the uninstaller.".to_string())?
}
