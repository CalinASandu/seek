//! Games the user may have forgotten: Steam's own record of when each was last played. A game is
//! only suggested when it has an uninstaller in the Apps list, and it is removed through it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::AppRow;

const DAY_MS: i64 = 86_400_000;
/// Suggested when not played in this many days and at least this big.
pub const GAME_DAYS: i64 = 90;
pub const GAME_MIN: u64 = 5 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    /// The Apps list row that uninstalls it.
    pub app_id: String,
    pub name: String,
    pub folder: String,
    pub size: u64,
    /// When Steam says it was last played; `None` = never since it was installed.
    pub last_played_ms: Option<i64>,
    /// When Steam last updated it (the install date when it was never played).
    pub updated_ms: i64,
}

/// The value of `"key"   "value"` on a line of a VDF/ACF file, unescaped.
fn value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    text.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix(&needle)?.trim_start();
        let inner = rest.strip_prefix('"')?.strip_suffix('"')?;
        Some(inner.replace("\\\\", "\\"))
    })
}

/// Every library folder in `libraryfolders.vdf` (Steam's own folder included).
pub fn steam_libraries(steam_root: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(steam_root.join(r"steamapps\libraryfolders.vdf")) else {
        return vec![steam_root.to_path_buf()];
    };
    let mut libs: Vec<PathBuf> = text
        .lines()
        .filter_map(|l| {
            let rest = l.trim_start().strip_prefix("\"path\"")?.trim();
            Some(PathBuf::from(rest.strip_prefix('"')?.strip_suffix('"')?.replace("\\\\", "\\")))
        })
        .collect();
    if libs.is_empty() {
        libs.push(steam_root.to_path_buf());
    }
    libs
}

/// The installed games of every library, with Steam's sizes and play dates. Each library's
/// `steamapps\appmanifest_*.acf` files are read; an unreadable one is skipped.
pub fn steam_games(steam_root: &Path) -> Vec<(String, Game)> {
    let mut out = Vec::new();
    for lib in steam_libraries(steam_root) {
        let apps = lib.join("steamapps");
        let Ok(rd) = std::fs::read_dir(&apps) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            let (Some(appid), Some(title), Some(dir)) = (value(&text, "appid"), value(&text, "name"), value(&text, "installdir")) else { continue };
            let num = |k: &str| value(&text, k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
            let played = num("LastPlayed");
            out.push((
                appid,
                Game {
                    app_id: String::new(),
                    name: title,
                    folder: apps.join("common").join(dir).to_string_lossy().into_owned(),
                    size: u64::try_from(num("SizeOnDisk")).unwrap_or(0),
                    last_played_ms: (played > 0).then_some(played * 1000),
                    updated_ms: num("LastUpdated") * 1000,
                },
            ));
        }
    }
    out
}

/// The games not played in `GAME_DAYS` (or never played since installed that long ago) of at
/// least `GAME_MIN`, that have an uninstaller in `apps` (`Steam App <id>`). Largest first.
pub fn forgotten_games(games: Vec<(String, Game)>, apps: &[AppRow], now_ms: i64) -> Vec<Game> {
    let cut = now_ms - GAME_DAYS * DAY_MS;
    let mut out: Vec<Game> = games
        .into_iter()
        .filter(|(_, g)| g.size >= GAME_MIN && g.last_played_ms.unwrap_or(g.updated_ms) < cut)
        .filter_map(|(appid, mut g)| {
            let key = format!("\\Steam App {appid}");
            let app = apps.iter().find(|a| a.can_uninstall && a.id.ends_with(&key))?;
            g.app_id = app.id.clone();
            Some(g)
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.size));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;
    const GB: u64 = 1024 * 1024 * 1024;

    fn acf(id: &str, name: &str, dir: &str, size: u64, played_s: i64, updated_s: i64) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{dir}\"\n\t\"LastUpdated\"\t\t\"{updated_s}\"\n\t\"LastPlayed\"\t\t\"{played_s}\"\n\t\"SizeOnDisk\"\t\t\"{size}\"\n}}\n"
        )
    }

    fn app(id: &str, can: bool) -> AppRow {
        AppRow {
            id: format!("HKLM64\\{id}"),
            name: id.into(),
            publisher: String::new(),
            version: String::new(),
            size: 0,
            install_date: None,
            icon: None,
            folder: None,
            folder_source: None,
            folder_guessed: false,
            can_uninstall: can,
            note: None,
            running: false,
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let steam = dir.path().join("Steam");
        let lib = dir.path().join("Lib");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::create_dir_all(lib.join("steamapps")).unwrap();
        let vdf = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            steam.to_string_lossy().replace('\\', "\\\\"),
            lib.to_string_lossy().replace('\\', "\\\\")
        );
        std::fs::write(steam.join(r"steamapps\libraryfolders.vdf"), vdf).unwrap();
        let old = (NOW - 200 * DAY_MS) / 1000;
        let recent = (NOW - 10 * DAY_MS) / 1000;
        std::fs::write(steam.join(r"steamapps\appmanifest_1.acf"), acf("1", "Old Big", "OldBig", 60 * GB, old, old)).unwrap();
        std::fs::write(lib.join(r"steamapps\appmanifest_2.acf"), acf("2", "Played", "Played", 60 * GB, recent, old)).unwrap();
        std::fs::write(lib.join(r"steamapps\appmanifest_3.acf"), acf("3", "Small", "Small", GB, old, old)).unwrap();
        std::fs::write(lib.join(r"steamapps\appmanifest_4.acf"), acf("4", "Never Played", "Never", 9 * GB, 0, old)).unwrap();
        std::fs::write(lib.join(r"steamapps\appmanifest_5.acf"), acf("5", "No Uninstaller", "NoUn", 9 * GB, old, old)).unwrap();
        (dir, steam)
    }

    #[test]
    fn steam_games_reads_libraries_and_last_played() {
        let (_d, steam) = setup();
        let games = steam_games(&steam);
        assert_eq!(games.len(), 5);
        let (_, old) = games.iter().find(|(id, _)| id == "1").unwrap();
        assert_eq!(old.name, "Old Big");
        assert_eq!(old.size, 60 * GB);
        assert!(old.folder.ends_with(r"steamapps\common\OldBig"));
        let (_, never) = games.iter().find(|(id, _)| id == "4").unwrap();
        assert_eq!(never.last_played_ms, None);
    }

    #[test]
    fn only_old_big_games_with_an_uninstaller_are_suggested() {
        let (_d, steam) = setup();
        let apps: Vec<AppRow> = ["Steam App 1", "Steam App 2", "Steam App 3", "Steam App 4"].iter().map(|a| app(a, true)).chain([app("Steam App 5", false)]).collect();
        let got = forgotten_games(steam_games(&steam), &apps, NOW);
        let names: Vec<&str> = got.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Old Big", "Never Played"], "played recently, under 5 GB, or no uninstaller: left out");
        assert_eq!(got[0].app_id, "HKLM64\\Steam App 1");
    }

    #[test]
    fn steam_app_ids_match_whole_ids_only() {
        let (_d, steam) = setup();
        let apps = vec![app("Steam App 11", true)];
        assert!(forgotten_games(steam_games(&steam), &apps, NOW).is_empty(), "app 1 is not app 11");
    }
}
