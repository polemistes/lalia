// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! File dialogs. The page asks for them here and not through the dialog
//! plugin's own commands, because on Linux those open a dialog for choosing
//! files without saying which window it belongs to. A tiling window manager
//! then treats it as one more program and squeezes it in beside the others.
//!
//! On Linux the dialog is the desktop's own, shown by the XDG desktop
//! portal (the plugin's `xdg-portal` feature) in a process of its own.

use serde::Deserialize;
use tauri::{AppHandle, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

/// What to ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    /// Any number of files that exist.
    Files,
    /// One file that exists.
    File,
    Folder,
    /// A file to write. The dialog asks before one that exists is taken.
    Save,
}

/// Ask for files or a folder. `folder` is where the dialog starts (at first
/// the Downloads folder, for saving), `name` the file name filled in for
/// saving. None when the user cancelled.
#[tauri::command]
pub async fn pick(
    window: WebviewWindow,
    what: Pick,
    title: String,
    folder: Option<String>,
    name: Option<String>,
) -> Result<Option<Vec<String>>, String> {
    #[cfg(desktop)]
    {
        use std::path::PathBuf;
        use tauri::Manager;

        // To save in: the folder given, Downloads, or the home folder. To
        // choose files, the dialog's own start will do (files used lately).
        let saving = matches!(what, Pick::Save | Pick::Folder);
        let start = [
            folder.map(PathBuf::from),
            window.path().download_dir().ok().filter(|_| saving),
            window.path().home_dir().ok().filter(|_| saving),
        ]
        .into_iter()
        .flatten()
        .find(|d| d.is_dir());
        let mut dialog = window.dialog().file().set_parent(&window).set_title(title);
        if let Some(start) = start {
            dialog = dialog.set_directory(start);
        }
        if let Some(name) = name {
            dialog = dialog.set_file_name(name);
        }
        // Waits until the user is done, so not on a thread the rest of the
        // program needs: there may be a dialog open in every window.
        let chosen = tauri::async_runtime::spawn_blocking(move || match what {
            Pick::Files => dialog.blocking_pick_files(),
            Pick::File => dialog.blocking_pick_file().map(|f| vec![f]),
            Pick::Folder => dialog.blocking_pick_folder().map(|f| vec![f]),
            Pick::Save => dialog.blocking_save_file().map(|f| vec![f]),
        })
        .await
        .map_err(|e| e.to_string())?;
        chosen
            .map(|files| {
                files
                    .into_iter()
                    .map(|f| {
                        f.into_path()
                            .map_err(|e| e.to_string())?
                            .into_os_string()
                            .into_string()
                            .map_err(|n| {
                                format!("the name {} is not valid text", n.to_string_lossy())
                            })
                    })
                    .collect()
            })
            .transpose()
    }
    #[cfg(not(desktop))]
    {
        let _ = (window, what, title, folder, name);
        Err("this device has no file dialog".into())
    }
}

/// Save an attachment on Android, where the user makes the file in the
/// system's own dialog and the program gets an address to write to instead
/// of a path. Answers false when the user cancelled.
#[tauri::command]
pub async fn save_attachment_as(app: AppHandle, id: i64) -> Result<bool, String> {
    #[cfg(target_os = "android")]
    {
        use std::io::Write;
        use tauri::Manager;
        use tauri_plugin_fs::{FsExt, OpenOptions};

        tauri::async_runtime::spawn_blocking(move || {
            let core = app.state::<crate::AppState>().core.clone();
            let name = core.attachment_file_name(id).map_err(|e| e.message)?;
            let content = core.attachment_content(id).map_err(|e| e.message)?;
            let Some(to) = app.dialog().file().set_file_name(name).blocking_save_file() else {
                return Ok(false);
            };
            let mut how = OpenOptions::new();
            how.write(true).truncate(true);
            app.fs()
                .open(to, how)
                .and_then(|mut f| f.write_all(&content.data).and_then(|()| f.sync_all()))
                .map_err(|e| format!("cannot write the file: {e}"))?;
            Ok(true)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, id);
        Err("only for Android".into())
    }
}
