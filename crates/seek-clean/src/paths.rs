//! Canonical form and comparison of Windows paths.
//!
//! Safety rules compare paths as strings, so every spelling of the same place must reduce to one
//! string: case, `/` vs `\`, `\\?\`, `.` and `..`, trailing slashes and 8.3 short names.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT, COINIT_APARTMENTTHREADED};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFinalPathNameByHandleW, GetLongPathNameW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};

/// Lowercased, `\\?\` stripped, `.`/`..` resolved lexically (never touching the disk), trailing
/// slash removed, and 8.3 short names expanded for the longest prefix that exists. The path
/// itself need not exist. A drive root is `c:`.
pub fn canon(p: &Path) -> String {
    let raw = p.to_string_lossy().replace('/', "\\");
    let lexical = lexical(&strip_verbatim(&raw));
    let expanded = if lexical.contains('~') { expand_short(&lexical) } else { lexical };
    expanded.to_lowercase()
}

/// True when the path, as written, has a spelling `canon` reads differently from Win32: a `:` anywhere
/// but the drive letter (a stream name, `::$INDEX_ALLOCATION`) or a segment that ends in `.` or a space (`.`, `..`, `...`, `foo.`, `foo `: Windows trims these, so the path judged is not the one moved). A leading
/// `\\?\` is ignored here (it is judged elsewhere). Callers that act on the raw spelling refuse these.
pub fn has_odd_spelling(p: &Path) -> bool {
    let raw = p.to_string_lossy();
    let rest = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let after_drive = match rest.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => &rest[2..],
        _ => rest,
    };
    after_drive.contains(':') || after_drive.split(['\\', '/']).any(|seg| seg.ends_with('.') || seg.ends_with(' '))
}

/// Like `canon` but never touches the disk: 8.3 short names stay as written. For callers that
/// must not wait on a drive that may be gone.
pub fn canon_lexical(p: &Path) -> String {
    let raw = p.to_string_lossy().replace('/', "\\");
    lexical(&strip_verbatim(&raw)).to_lowercase()
}

/// True if `child` is `parent` or lies under it, compared by whole segments. Both must already
/// be in `canon` form. `c:\program files extra` is not inside `c:\program files`.
pub fn is_inside(child: &str, parent: &str) -> bool {
    let parent = parent.trim_end_matches('\\');
    if parent.is_empty() {
        return false;
    }
    child == parent
        || (child.len() > parent.len()
            && child.starts_with(parent)
            && child.as_bytes()[parent.len()] == b'\\')
}

fn strip_verbatim(raw: &str) -> String {
    if let Some(head) = raw.get(..8) {
        if head.eq_ignore_ascii_case("\\\\?\\UNC\\") {
            // `\\?\UNC\server\share` is `\\server\share`.
            return format!("\\\\{}", &raw[8..]);
        }
    }
    if raw.starts_with("\\\\?\\") || raw.starts_with("\\\\.\\") {
        return raw[4..].to_string();
    }
    raw.to_string()
}

/// Resolve `.`/`..` and drop empty segments and trailing dots and spaces (which Win32 ignores).
fn lexical(raw: &str) -> String {
    let unc = raw.starts_with("\\\\");
    let mut segs: Vec<&str> = raw.split('\\').filter(|s| !s.is_empty()).collect();
    // The part that `..` can never pop: `\\server\share` or `c:`.
    let keep = if unc {
        segs.len().min(2)
    } else if segs.first().is_some_and(|s| s.len() == 2 && s.as_bytes()[1] == b':') {
        1
    } else {
        0
    };
    let rooted = keep > 0;
    let tail = segs.split_off(keep);
    let mut out: Vec<&str> = Vec::new();
    for s in tail {
        if s == "." {
            continue;
        }
        if s == ".." {
            if !out.is_empty() && *out.last().unwrap() != ".." {
                out.pop();
            } else if !rooted {
                out.push("..");
            }
            continue;
        }
        // An alternate data stream (`dir:x`, `dir::$INDEX_ALLOCATION`) names the same item.
        let s = s.split(':').next().unwrap_or("");
        let trimmed = s.trim_end_matches(['.', ' ']);
        if trimmed.is_empty() {
            continue;
        }
        out.push(trimmed);
    }
    let mut result = String::new();
    if unc {
        result.push_str("\\\\");
    }
    result.push_str(&segs.join("\\"));
    for s in out {
        if !result.is_empty() && !result.ends_with("\\\\") {
            result.push('\\');
        }
        result.push_str(s);
    }
    result
}

/// Expand short names using the longest prefix that exists on disk. Prefixes with no `~` cannot
/// contain a short name, so the search stops there.
pub(crate) fn expand_short(path: &str) -> String {
    let mut cuts: Vec<usize> = path.match_indices('\\').map(|(i, _)| i).collect();
    cuts.push(path.len());
    for &cut in cuts.iter().rev() {
        let prefix = &path[..cut];
        if prefix.len() <= 2 {
            break;
        }
        if !prefix.contains('~') {
            break;
        }
        if let Some(long) = long_path(prefix) {
            return format!("{}{}", long, &path[cut..]);
        }
    }
    path.to_string()
}

fn long_path(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `wide` is NUL-terminated and outlives the call; `buf` is a valid buffer.
        let n = unsafe { GetLongPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..n]));
        }
        buf.resize(n + 1, 0);
    }
}

/// The letter of a path that starts `X:` (a drive path or a drive root), as written. The one place
/// that says what a drive-letter prefix is; callers add their own rule for what may follow.
pub(crate) fn drive_letter(s: &str) -> Option<char> {
    match s.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => Some(*d as char),
        _ => None,
    }
}

/// True for `X:\...` or `X:/...` only. Relative paths, UNC and `\\?\` paths, `::{CLSID}` shell
/// names and `shell:` names are all refused, and so is an odd spelling (`has_odd_spelling`), before
/// Windows gets to resolve them.
pub fn is_plain_drive_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    drive_letter(&s).is_some() && matches!(s.as_bytes().get(2), Some(b'\\' | b'/')) && !has_odd_spelling(path)
}

/// A folder the recycle bin or the system keeps for itself, on any drive, in any case. `canon` form.
pub(crate) fn in_system_store(canon_path: &str) -> bool {
    canon_path
        .split('\\')
        .any(|s| s == "$recycle.bin" || s == "system volume information")
}

/// A Win32 handle closed exactly once, on drop. An invalid handle is not closed.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

// SAFETY: a kernel handle is just a number the kernel keeps for the process; any thread may use
// or close it.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle came from the call that opened it and is closed only here.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// A COM apartment entered on the calling thread, left on drop. Hold it for as long as COM
/// objects made on this thread live: declare it before them so it drops after them.
pub(crate) struct Com;

impl Com {
    /// Enters a single-threaded apartment (plus `extra` flags). The error text names the failure.
    pub(crate) fn enter(extra: COINIT) -> Result<Com, String> {
        // SAFETY: balanced by the CoUninitialize in Drop, on this same thread, only if this succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | extra) };
        if hr.is_err() {
            return Err(format!("CoInitializeEx failed: {hr:?}"));
        }
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: `enter` succeeded on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Opens a file or folder without reading its contents and without following a link in the
/// last segment. Parent links are still followed by Windows, which `real_location` relies on.
pub(crate) fn open_query(path: &Path) -> Option<OwnedHandle> {
    open_flags(path, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
}

fn open_flags(path: &Path, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<OwnedHandle> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    };
    h.ok().map(OwnedHandle)
}

/// Where an existing path really is, in `canon` form, with every link in its parents resolved
/// (a junction into `C:\Windows` shows up as `c:\windows\...`). A link in the last segment is
/// reported as itself. `None` if it can't be opened.
pub fn real_location(path: &Path) -> Option<String> {
    final_path(open_query(path)?.0)
}

/// Like `real_location`, but a link in the last segment is followed to its target too.
pub fn target_location(path: &Path) -> Option<String> {
    final_path(open_flags(path, FILE_FLAG_BACKUP_SEMANTICS)?.0)
}

/// Where an open handle really is, in `canon` form. `h` must stay valid for the call.
pub(crate) fn final_path(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `h` is a valid handle and `buf` a valid buffer.
        let n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, FILE_NAME_NORMALIZED) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            let s = String::from_utf16_lossy(&buf[..n]);
            return Some(canon(Path::new(&s)));
        }
        buf.resize(n + 1, 0);
    }
}

/// Test helper: makes a junction `link` -> `target` with `mklink /J`. Tests must `assert!` the
/// result: a junction test that quietly skips proves nothing.
#[cfg(test)]
pub(crate) fn make_junction(link: &Path, target: &Path) -> bool {
    // `mklink` reads a `/` as a switch, so only backslashes.
    let fix = |p: &Path| p.to_string_lossy().replace('/', "\\");
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(fix(link))
        .arg(fix(target))
        .output();
    match out {
        Ok(o) if o.status.success() => true,
        other => {
            eprintln!("mklink /J failed: {other:?}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;

    #[test]
    fn real_location_resolves_a_junction_in_the_parents() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("f.txt"), b"x").unwrap();
        let junc = dir.path().join("junc");
        assert!(make_junction(&junc, &real));
        let via = real_location(&junc.join("f.txt")).unwrap();
        let direct = real_location(&real.join("f.txt")).unwrap();
        assert_eq!(via, direct);
        assert!(via.ends_with(r"\real\f.txt"), "{via}");
        assert!(real_location(&dir.path().join("missing")).is_none());
    }

    fn c(p: &str) -> String {
        canon(Path::new(p))
    }

    fn short_of(path: &str) -> Option<String> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
        (n > 0 && n < buf.len()).then(|| String::from_utf16_lossy(&buf[..n]))
    }

    #[test]
    fn spellings_reduce_to_one_form() {
        let want = r"c:\windows\system32\x";
        for p in [
            r"C:\Windows\System32\x",
            r"c:\WINDOWS\system32\x",
            r"C:/Windows/System32/x",
            r"\\?\C:\Windows\System32\x",
            r"C:\Windows\.\System32\x\",
            r"C:\Users\me\..\..\Windows\System32\x",
            r"C:\Windows\System32\x\..\x",
        ] {
            assert_eq!(c(p), want, "{p}");
        }
    }

    #[test]
    fn roots_unc_and_overshooting_dotdot() {
        assert_eq!(c(r"C:\"), "c:");
        assert_eq!(c(r"C:"), "c:");
        assert_eq!(c(r"C:\..\..\Windows"), r"c:\windows");
        assert_eq!(c(r"\\?\UNC\Server\Share\a\..\b"), r"\\server\share\b");
        assert_eq!(c(r"\\Server\Share\"), r"\\server\share");
        assert_eq!(c(r"C:\Windows.\x "), r"c:\windows\x");
    }

    #[test]
    fn is_inside_compares_whole_segments() {
        assert!(is_inside(r"c:\program files\app", r"c:\program files"));
        assert!(is_inside(r"c:\program files", r"c:\program files"));
        assert!(!is_inside(r"c:\program files extra\x", r"c:\program files"));
        assert!(!is_inside(r"c:\program", r"c:\program files"));
        assert!(is_inside(r"c:\x", "c:"));
        assert!(!is_inside(r"d:\x", "c:"));
        assert!(!is_inside(r"c:\x", ""));
    }

    #[test]
    fn short_name_of_a_missing_file_under_program_files_expands() {
        let long = std::env::var("ProgramFiles").expect("ProgramFiles");
        let Some(short) = short_of(&long) else {
            panic!("GetShortPathNameW failed on Program Files");
        };
        if short.eq_ignore_ascii_case(&long) {
            eprintln!("8.3 names are off for Program Files here; expansion not asserted");
            assert_eq!(c(&format!(r"{long}\nope\x")), format!(r"{}\nope\x", long.to_lowercase()));
            return;
        }
        assert_eq!(c(&format!(r"{short}\nope\x")), format!(r"{}\nope\x", long.to_lowercase()));
    }

    #[test]
    fn short_name_expansion_against_a_real_short_name() {
        let dir = tempfile::tempdir().unwrap();
        let long_dir = dir.path().join("a long folder name here");
        std::fs::create_dir(&long_dir).unwrap();
        let long_str = long_dir.to_string_lossy().into_owned();
        let Some(short) = short_of(&long_str) else {
            eprintln!("no short name available; skipped");
            return;
        };
        if short.eq_ignore_ascii_case(&long_str) {
            eprintln!("8.3 names are off on the temp drive; skipped");
            return;
        }
        let from_short = canon(&Path::new(&short).join("missing").join("f.txt"));
        let from_long = canon(&long_dir.join("missing").join("f.txt"));
        assert_eq!(from_short, from_long);
        assert!(!from_short.contains('~') || long_str.contains('~'), "{from_short}");
    }
}
