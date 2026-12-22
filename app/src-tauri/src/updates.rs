//! App updates from GitHub Releases. The window asks once a day whether a newer signed installer is
//! out; nothing is downloaded or installed until the user clicks.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::cleanup::CleanState;
use crate::TRAY_ID;

/// The newer version the last check found.
#[derive(Default)]
pub struct Updates(Mutex<Option<Update>>);

/// Only a copy put there by the installer updates itself (its uninstaller sits next to it). A build run
/// from the source folder would otherwise replace the developer's service with the released one.
fn installed(exe: &Path) -> bool {
    exe.with_file_name("uninstall.exe").is_file()
}

fn show_tray(app: &AppHandle, visible: bool) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(visible);
    }
}

/// The newer version's number, or null when this is the newest (or not an installed copy).
#[tauri::command]
pub async fn update_check(app: AppHandle, updates: State<'_, Updates>) -> Result<Option<String>, String> {
    if !std::env::current_exe().is_ok_and(|exe| installed(&exe)) {
        return Ok(None);
    }
    let tray = app.clone();
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(30))
        // The plugin's own hook drops the tray icon for good, also when the admin prompt is then declined.
        .on_before_exit(move || show_tray(&tray, false))
        // Restart without this run's arguments: `--minimized` would bring Seek back hidden.
        .restart_after_install(false)
        .installer_arg("/R")
        .build()
        .map_err(|e| e.to_string())?;
    let found = updater.check().await.map_err(|e| {
        tracing::info!("couldn't check for updates: {e}");
        e.to_string()
    })?;
    let version = found.as_ref().map(|u| u.version.clone());
    *updates.0.lock().unwrap_or_else(|e| e.into_inner()) = found;
    Ok(version)
}

/// Downloads the version `update_check` found (its signature is checked), lets a removal in flight finish
/// and starts the installer, which asks for admin rights and opens Seek again. Returns only if that failed.
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    updates: State<'_, Updates>,
    clean: State<'_, Arc<CleanState>>,
    progress: Channel<u8>,
) -> Result<(), String> {
    let update = updates.0.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("There is no update to install.")?;
    let (mut done, mut told) = (0u64, 0u8);
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let pct = total.filter(|t| *t > 0).map_or(0, |t| (done * 100 / t).min(100) as u8);
                if pct > told {
                    told = pct;
                    let _ = progress.send(pct);
                }
            },
            || (),
        )
        .await
        .map_err(|e| format!("The update couldn't be downloaded: {e}"))?;

    let clean = clean.inner().clone();
    // Both block: the removal's last files, then the admin prompt.
    let result = tauri::async_runtime::spawn_blocking(move || {
        let result = if clean.finish_in_flight(Duration::from_secs(120)) {
            // Ends this process when the installer starts.
            update.install(bytes).map_err(|e| format!("The update wasn't installed: {e}"))
        } else {
            Err("Seek is still removing files. Update when it's done.".to_string())
        };
        clean.keep_running();
        result
    })
    .await
    .map_err(|e| e.to_string())?;
    show_tray(&app, true);
    result
}

#[cfg(test)]
mod tests {
    use super::installed;

    #[test]
    fn only_a_copy_next_to_its_uninstaller_updates_itself() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("seek-app.exe");
        assert!(!installed(&exe));
        std::fs::write(dir.path().join("uninstall.exe"), b"").unwrap();
        assert!(installed(&exe));
    }
}
