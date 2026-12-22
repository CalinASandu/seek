//! The built-in list of clutter that builds up by itself: where each kind lives, what removing it
//! does, and whether it may ever be cleaned automatically. Only kinds on this list can be.

use std::path::{Path, PathBuf};

/// The known folder a kind's paths start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// The user's temporary folder (`%TEMP%`).
    Temp,
    /// `AppData\Local`.
    Local,
    /// `AppData\Roaming`.
    Roaming,
    /// The Windows folder.
    Windows,
    ProgramData,
    /// The user's profile folder.
    Profile,
}

pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// One plain sentence: what it is and what happens after it is removed.
    pub about: &'static str,
    /// Folders relative to a base; `*` stands for exactly one folder name (a browser profile).
    /// The items are the entries directly inside, never the folder itself.
    pub paths: &'static [(Base, &'static str)],
    /// Only entries with nothing changed in this many days count. 0 = everything inside.
    pub older_than_days: u32,
    /// Inside the Windows folder or ProgramData: removed for good after one UAC prompt, by hand only.
    pub needs_admin: bool,
    /// May be switched on for auto-clean. Never true for an admin kind.
    pub auto_allowed: bool,
}

use Base::*;

pub static KINDS: &[Kind] = &[
    Kind {
        id: "temp",
        name: "Temporary files",
        about: "Files apps left in your temporary folder. Anything changed in the last 7 days stays.",
        paths: &[(Temp, "")],
        older_than_days: 7,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "crash-dumps",
        name: "App crash dumps",
        about: "Snapshots apps saved when they crashed. Only useful when reporting that crash.",
        paths: &[(Local, "CrashDumps")],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "error-reports",
        name: "Error reports",
        about: "Reports Windows kept about app problems after sending or queuing them.",
        paths: &[(Local, r"Microsoft\Windows\WER")],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "browser-caches",
        name: "Browser caches",
        about: "Copies of web pages and images. Your browser downloads them again when a page needs them; bookmarks, passwords and history stay.",
        paths: &[
            (Local, r"Google\Chrome\User Data\*\Cache"),
            (Local, r"Google\Chrome\User Data\*\Code Cache"),
            (Local, r"Google\Chrome\User Data\*\GPUCache"),
            (Local, r"Microsoft\Edge\User Data\*\Cache"),
            (Local, r"Microsoft\Edge\User Data\*\Code Cache"),
            (Local, r"Microsoft\Edge\User Data\*\GPUCache"),
            (Local, r"BraveSoftware\Brave-Browser\User Data\*\Cache"),
            (Local, r"BraveSoftware\Brave-Browser\User Data\*\Code Cache"),
            (Local, r"BraveSoftware\Brave-Browser\User Data\*\GPUCache"),
            (Local, r"Vivaldi\User Data\*\Cache"),
            (Local, r"Vivaldi\User Data\*\Code Cache"),
            (Local, r"Opera Software\Opera Stable\Cache"),
            (Local, r"Mozilla\Firefox\Profiles\*\cache2"),
        ],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "app-caches",
        name: "App caches",
        about: "Caches of Discord, Slack, VS Code and Steam's store pages. Each app rebuilds them as it needs them.",
        paths: &[
            (Roaming, r"discord\Cache"),
            (Roaming, r"discord\Code Cache"),
            (Roaming, r"discord\GPUCache"),
            (Roaming, r"Slack\Cache"),
            (Roaming, r"Slack\Code Cache"),
            (Roaming, r"Slack\GPUCache"),
            (Roaming, r"Code\Cache"),
            (Roaming, r"Code\CachedData"),
            (Roaming, r"Code\Code Cache"),
            (Local, r"Steam\htmlcache"),
        ],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "shader-caches",
        name: "Graphics shader caches",
        about: "Shaders your graphics driver compiled for games. They are rebuilt the next time a game needs them, which can make its first start a little slower.",
        paths: &[(Local, r"NVIDIA\DXCache"), (Local, r"NVIDIA\GLCache"), (Local, r"AMD\DxCache"), (Local, "D3DSCache")],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "dev-caches",
        name: "Developer caches",
        about: "Packages npm, pip, Yarn, NuGet, Gradle and Cargo downloaded. They download them again when a project needs them.",
        paths: &[
            (Local, "npm-cache"),
            (Local, r"pip\cache"),
            (Local, r"Yarn\Cache"),
            (Local, r"NuGet\v3-cache"),
            (Profile, r".gradle\caches"),
            (Profile, r".cargo\registry\cache"),
        ],
        older_than_days: 0,
        needs_admin: false,
        auto_allowed: true,
    },
    Kind {
        id: "windows-temp",
        name: "Windows temporary files",
        about: "Files Windows and installers left in the Windows temporary folder. Anything changed in the last 7 days stays.",
        paths: &[(Windows, "Temp")],
        older_than_days: 7,
        needs_admin: true,
        auto_allowed: false,
    },
    Kind {
        id: "update-downloads",
        name: "Windows Update downloads",
        about: "Update files Windows already installed. Windows downloads again anything it still needs.",
        paths: &[(Windows, r"SoftwareDistribution\Download")],
        older_than_days: 10,
        needs_admin: true,
        auto_allowed: false,
    },
    Kind {
        id: "delivery-optimization",
        name: "Delivery Optimization cache",
        about: "Update pieces Windows keeps to share with other PCs. Windows makes new ones when needed.",
        paths: &[(Windows, r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache")],
        older_than_days: 0,
        needs_admin: true,
        auto_allowed: false,
    },
    Kind {
        id: "windows-crash-dumps",
        name: "Windows crash dumps",
        about: "Memory snapshots Windows saved after a blue screen or a driver problem. Only useful when diagnosing that crash.",
        paths: &[(Windows, "Minidump"), (Windows, "LiveKernelReports")],
        older_than_days: 0,
        needs_admin: true,
        auto_allowed: false,
    },
    Kind {
        id: "windows-error-reports",
        name: "Windows error reports (all users)",
        about: "Error reports Windows kept for every user after sending or queuing them.",
        paths: &[(ProgramData, r"Microsoft\Windows\WER")],
        older_than_days: 0,
        needs_admin: true,
        auto_allowed: false,
    },
];

/// The kind with this id.
pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// Where the bases are on this PC, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownFolders {
    pub temp: PathBuf,
    pub local: PathBuf,
    pub roaming: PathBuf,
    pub windows: PathBuf,
    pub program_data: PathBuf,
    pub profile: PathBuf,
}

impl KnownFolders {
    pub fn base(&self, b: Base) -> &Path {
        match b {
            Temp => &self.temp,
            Local => &self.local,
            Roaming => &self.roaming,
            Windows => &self.windows,
            ProgramData => &self.program_data,
            Profile => &self.profile,
        }
    }

    /// From Windows' known folders (the Windows folder and ProgramData never from the environment).
    pub fn from_system() -> Result<KnownFolders, String> {
        use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_RoamingAppData};
        let need = |v: Option<String>, what: &str| v.filter(|s| !s.is_empty()).map(PathBuf::from).ok_or(format!("Windows didn't say where {what} is."));
        let mut k = KnownFolders {
            temp: PathBuf::new(),
            local: need(crate::protect::known_folder(&FOLDERID_LocalAppData), "AppData\\Local")?,
            roaming: need(crate::protect::known_folder(&FOLDERID_RoamingAppData), "AppData\\Roaming")?,
            windows: need(crate::protect::trusted_folder_env("windir"), "the Windows folder")?,
            program_data: need(crate::protect::trusted_folder_env("programdata"), "ProgramData")?,
            profile: need(crate::protect::known_folder(&FOLDERID_Profile), "your profile")?,
        };
        k.temp = temp_base(&std::env::temp_dir(), &k.local, &k.windows);
        Ok(k)
    }
}

/// The temp folder to clean: `%TEMP%` only when it is `AppData\Local\Temp` (or a folder in it)
/// or `Windows\Temp`. With TMP/TEMP unset Windows answers the profile, and a hand-set one can be
/// anything (AppData itself, a drive): every folder in it would look like old temp files, so
/// Windows' own place is used instead.
pub fn temp_base(temp: &Path, local: &Path, windows: &Path) -> PathBuf {
    let low = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let (t, own) = (low(temp), low(&local.join("Temp")));
    let fine = t == own || t.starts_with(&format!("{own}\\")) || t == low(&windows.join("Temp"));
    if fine { temp.to_path_buf() } else { local.join("Temp") }
}

/// The folders of `kind` on this PC: its paths with each `*` replaced by every folder
/// `list_dirs` finds there (it must leave out links). Folders that don't exist are for the
/// caller to drop.
pub fn resolve(kind: &Kind, known: &KnownFolders, list_dirs: &dyn Fn(&Path) -> Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for &(base, rel) in kind.paths {
        let mut found = vec![known.base(base).to_path_buf()];
        for seg in rel.split('\\').filter(|s| !s.is_empty()) {
            found = if seg == "*" { found.iter().flat_map(|p| list_dirs(p)).collect() } else { found.into_iter().map(|p| p.join(seg)).collect() };
        }
        out.extend(found);
    }
    out
}

/// This user's Downloads folder (wherever they moved it).
pub fn downloads_folder() -> Option<PathBuf> {
    crate::protect::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_is_only_trusted_where_windows_puts_it() {
        let k = known();
        let t = |p: &str| temp_base(Path::new(p), &k.local, &k.windows);
        assert_eq!(t(r"C:\Users\me\AppData\Local\Temp\"), PathBuf::from(r"C:\Users\me\AppData\Local\Temp\"));
        assert_eq!(t(r"c:\users\ME\appdata\local\temp\2"), PathBuf::from(r"c:\users\ME\appdata\local\temp\2"), "a session's own subfolder");
        assert_eq!(t(r"C:\Windows\Temp"), PathBuf::from(r"C:\Windows\Temp"));
        // TMP/TEMP unset (the profile), pointed at AppData itself, or at a drive: Windows' own place instead.
        for wrong in [r"C:\Users\me", r"C:\Users\me\AppData\Local", r"D:\", r"C:\Users\me\AppData\Local\Google", r"C:\Windows"] {
            assert_eq!(t(wrong), PathBuf::from(r"C:\Users\me\AppData\Local\Temp"), "{wrong}");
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
    fn every_kind_has_a_sentence_and_no_em_dash() {
        for k in KINDS {
            assert!(k.about.ends_with('.') && k.about.len() > 20, "{}", k.id);
            assert!(!k.about.contains('\u{2014}') && !k.name.contains('\u{2014}') && !k.about.contains("--"), "{}", k.id);
            assert_eq!(KINDS.iter().filter(|o| o.id == k.id).count(), 1, "{} twice", k.id);
        }
    }

    #[test]
    fn admin_kinds_are_never_auto_allowed_and_live_in_system_folders() {
        for k in KINDS {
            if k.needs_admin {
                assert!(!k.auto_allowed, "{}", k.id);
            }
            let system = k.paths.iter().any(|(b, _)| matches!(b, Windows | ProgramData));
            assert_eq!(system, k.needs_admin, "{}: admin exactly when in a system folder", k.id);
        }
    }

    #[test]
    fn wildcard_expands_one_segment_only() {
        let k = kind("browser-caches").unwrap();
        let ud = PathBuf::from(r"C:\Users\me\AppData\Local\Google\Chrome\User Data");
        let list = |p: &Path| if p == ud { vec![ud.join("Default"), ud.join("Profile 1")] } else { vec![] };
        let got = resolve(k, &known(), &list);
        assert!(got.contains(&ud.join(r"Default\Cache")));
        assert!(got.contains(&ud.join(r"Profile 1\GPUCache")));
        assert!(got.iter().all(|p| !p.to_string_lossy().contains('*')));
        assert_eq!(got.iter().filter(|p| p.starts_with(&ud)).count(), 6);
    }

    #[test]
    fn resolve_without_matches_leaves_wildcard_paths_out() {
        let got = resolve(kind("browser-caches").unwrap(), &known(), &|_| vec![]);
        assert_eq!(got, [PathBuf::from(r"C:\Users\me\AppData\Local\Opera Software\Opera Stable\Cache")]);
    }

    #[test]
    fn no_kind_resolves_to_a_known_folder_itself() {
        let k = known();
        let bases = [&k.local, &k.roaming, &k.windows, &k.program_data, &k.profile];
        let users = PathBuf::from(r"C:\Users");
        let list = |p: &Path| vec![p.join("Default")];
        for kind in KINDS {
            for p in resolve(kind, &k, &list) {
                assert!(!bases.contains(&&p) && p != users, "{} resolves to {}", kind.id, p.display());
                assert!(p.components().all(|c| !matches!(c, std::path::Component::ParentDir)), "{}", kind.id);
            }
        }
        // The one kind on a base itself is the temporary folder, which is never the profile or AppData.
        assert_eq!(resolve(kind("temp").unwrap(), &k, &list), std::slice::from_ref(&k.temp));
    }
}
