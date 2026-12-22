//! Types shared by the engine, the Tauri commands and (mirrored field for field) the UI.
//! Timestamps are unix epoch milliseconds. Everything serializes as camelCase.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Why an item is up for removal.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    Duplicate,
    Leftover,
    Uninstall,
    StaleData,
    /// A file the user ticked in a day of the Overview. Judged like a duplicate copy.
    Picked,
    /// Clutter that builds up by itself (a catalog kind) or a folder that looks like a cache.
    /// Inside a `needs_admin` catalog folder it is deleted for good; anywhere else it is recycled.
    Clutter,
    /// A big download or file the user may have forgotten. Judged like a duplicate copy.
    Forgotten,
}

/// Why an item cannot be removed. `NoRecycleBin`, `BinFull`, `PathTooLong`, `UnsupportedPath` and
/// `CloudPlaceholder` come from the pre-checks (`UnsupportedPath` also from `protect::lock_for`),
/// `LinkedPc` from the engine; the rest from `protect::lock_for`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Lock {
    SystemFolder,
    ProgramFiles,
    OtherUser,
    AppData,
    ToolFolder,
    NoRecycleBin,
    /// What is already in the drive's Recycle Bin leaves no room for the item.
    BinFull,
    /// The item, or something inside it, has a path too long for the bin to hold reliably.
    PathTooLong,
    CloudPlaceholder,
    Protected,
    LinkedPc,
    /// Not an absolute drive-letter path (relative, UNC, device, volume-GUID...). Fails closed.
    UnsupportedPath,
    /// The candidate is itself a link (junction or symlink). Never followed, never removed.
    ReparsePoint,
    /// A folder an app owns, found when the engine looked (at review or at removal).
    Claimed,
    /// Inside a folder Windows and other apps share (Microsoft, Common Files...). Never removed by an uninstall.
    SharedFolder,
    /// A folder with something inside Seek can't read, so what is in it is unknown.
    Unreadable,
}

/// How sure Seek is that a leftover folder is dead.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    VeryLikely,
    Likely,
    NotSure,
    ProbablyInUse,
}

/// One line of the "why we think so" list.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    pub text: String,
    pub points: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Candidate {
    /// Every copy of one group, removable or not. Locked copies still count as copies.
    #[serde(rename_all = "camelCase")]
    Duplicates { copies: Vec<PathBuf> },
    #[serde(rename_all = "camelCase")]
    Folder {
        path: PathBuf,
        why: Why,
        level: Option<Level>,
        reasons: Vec<Reason>,
    },
    /// A Start Menu shortcut (`.lnk`) an uninstall left behind. Always `Why::Uninstall`; the
    /// engine refuses anything that is not a `.lnk` file inside a Start Menu `Programs` folder.
    #[serde(rename_all = "camelCase")]
    Shortcut {
        path: PathBuf,
        level: Option<Level>,
        reasons: Vec<Reason>,
    },
    /// Seek's own stale file in ProgramData. Needs admin.
    #[serde(rename_all = "camelCase")]
    StaleFile { path: PathBuf },
    /// A file the user ticked in a day of the Overview. Always a file, never needs admin.
    #[serde(rename_all = "camelCase")]
    Picked { path: PathBuf },
    /// A file on a linked PC. Always refused, kept here so the rule has one place.
    #[serde(rename_all = "camelCase")]
    LinkedPc { path: String },
    /// A Smart suggestions item (`Clutter` or `Forgotten`): a file or, for `Clutter`, a folder.
    /// `size` and `files` are the index's: a cache is never walked to review it.
    #[serde(rename_all = "camelCase")]
    Item { path: PathBuf, why: Why, is_dir: bool, size: u64, files: u64, level: Option<Level>, reasons: Vec<Reason> },
}

/// One reviewed item: what the review sheet shows and what a commit compares the disk with. The
/// admin step receives it too (without the sheet-only fields), as the approved record to check
/// against, so the window and the elevated process judge the same thing.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub id: u32,
    pub path: String,
    /// Volume serial and file ID when reviewed: the same size and time are not enough to be the
    /// same file. `None` never matches, so such an item is never removed.
    #[serde(default)]
    pub file_id: Option<(u32, u64)>,
    pub size: u64,
    pub modified_ms: i64,
    pub is_dir: bool,
    pub files: u32,
    pub why: Why,
    pub lock: Option<Lock>,
    pub needs_admin: bool,
    pub group: Option<u32>,
    pub level: Option<Level>,
    pub reasons: Vec<Reason>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    pub token: String,
    pub items: Vec<ReviewItem>,
}

/// Serialized with a `kind` tag: `{ "kind": "moved", "binPath": ... }`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Outcome {
    Moved { bin_path: String },
    /// Deleted for good, not to the Recycle Bin: caches only. `kept` says what stayed because a
    /// program holds it open (the item's size is then what was freed).
    Deleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<String>,
    },
    Left { reason: String },
}

impl Outcome {
    /// Gone from where it was: moved to the Recycle Bin or deleted for good.
    pub fn removed(&self) -> bool {
        matches!(self, Outcome::Moved { .. } | Outcome::Deleted { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ItemOutcome {
    pub id: u32,
    pub path: String,
    pub size: u64,
    pub outcome: Outcome,
}

/// A moved item as Recently removed holds it, so Put back can name it without searching.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Recorded {
    /// The history entry's id.
    pub id: String,
    pub path: String,
    /// The admin step moved it: Put back can't restore it, the Recycle Bin can.
    pub needs_admin: bool,
}

/// How far a removal has got: sent before each item, while a cache is being deleted, and at the end.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Removing {
    pub done: u32,
    pub total: u32,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// The item being removed now (empty at the end).
    pub current: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommitResult {
    pub items: Vec<ItemOutcome>,
    pub moved_bytes: u64,
    pub stopped_early: Option<String>,
    /// The moved items that did reach Recently removed. Empty when nothing could be recorded.
    #[serde(default)]
    pub recorded: Vec<Recorded>,
    /// Why Recently removed couldn't record this commit; the items were moved all the same.
    #[serde(default)]
    pub history_error: Option<String>,
    /// A notice about Recently removed that is not a failure: a damaged file was set aside and a new
    /// one started. Everything was recorded; Put back is unaffected.
    #[serde(default)]
    pub history_note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ElevatedJob {
    pub user_sid: String,
    /// The window's process id, so the elevated copy can check who started it. 0 when missing.
    #[serde(default)]
    pub window_pid: u32,
    pub items: Vec<ReviewItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DupCopy {
    /// Names the copy within its group, for as long as the scan's results are kept.
    pub id: u32,
    pub path: String,
    pub device_id: String,
    pub size: u64,
    pub modified: i64,
    pub lock: Option<Lock>,
    pub suggested_keep: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DupGroup {
    /// The scan that found it: a request for a group of an older scan is refused.
    pub scan: u64,
    pub id: u32,
    pub name: String,
    pub size: u64,
    pub copies: Vec<DupCopy>,
    pub freeable: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LeftoverRow {
    /// Set when the app lists the row; a review asks for the row by it. 0 until then.
    pub id: u32,
    pub path: String,
    pub parent: String,
    pub size: u64,
    pub modified: i64,
    pub needs_admin: bool,
    pub level: Level,
    pub reasons: Vec<Reason>,
    pub contents: Vec<String>,
}

/// Where an app's folder came from. Only `InstallLocation` is something the app said itself.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum FolderSource {
    InstallLocation,
    Icon,
    Uninstaller,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub size: u64,
    pub install_date: Option<i64>,
    pub icon: Option<String>,
    pub folder: Option<String>,
    /// Not sent to the window (it gets `folder_guessed`); Task 13 reads it.
    #[serde(skip)]
    pub folder_source: Option<FolderSource>,
    /// True when the folder did not come from `InstallLocation`: Seek's best guess.
    pub folder_guessed: bool,
    /// False when Seek can't tell what to run to uninstall this app.
    pub can_uninstall: bool,
    pub note: Option<String>,
    pub running: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_and_level_serialize_as_camel_case_strings() {
        assert_eq!(serde_json::to_string(&Lock::NoRecycleBin).unwrap(), "\"noRecycleBin\"");
        assert_eq!(serde_json::to_string(&Lock::BinFull).unwrap(), "\"binFull\"");
        assert_eq!(serde_json::to_string(&Lock::SharedFolder).unwrap(), "\"sharedFolder\"");
        assert_eq!(serde_json::to_string(&Lock::Unreadable).unwrap(), "\"unreadable\"");
        assert_eq!(serde_json::to_string(&Lock::PathTooLong).unwrap(), "\"pathTooLong\"");
        assert_eq!(serde_json::to_string(&Level::ProbablyInUse).unwrap(), "\"probablyInUse\"");
        assert_eq!(serde_json::to_string(&Why::StaleData).unwrap(), "\"staleData\"");
    }

    #[test]
    fn dup_copy_fields_are_camel_case() {
        let c = DupCopy {
            id: 0,
            path: "c:\\a".into(),
            device_id: "d".into(),
            size: 1,
            modified: 2,
            lock: Some(Lock::ProgramFiles),
            suggested_keep: true,
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["deviceId"], "d");
        assert_eq!(v["suggestedKeep"], true);
        assert_eq!(v["lock"], "programFiles");
        assert_eq!(serde_json::from_value::<DupCopy>(v).unwrap(), c);
    }

    #[test]
    fn outcome_is_tagged() {
        let o = Outcome::Moved { bin_path: "x".into() };
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(v["kind"], "moved");
        assert_eq!(v["binPath"], "x");
        assert_eq!(serde_json::from_value::<Outcome>(v).unwrap(), o);
    }
}
