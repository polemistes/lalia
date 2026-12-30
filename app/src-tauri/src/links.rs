// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Mail links (`mailto:`): from messages, from the browser when Lalia is
//! the system's mail program, and from another start of the app. They wait
//! here until the page of the main window takes them; it opens a message to
//! write for each. What a link may ask for is decided in the core
//! (`parse_mailto`). Nothing is ever sent by a link.

use std::sync::Mutex;

use tauri::{Emitter, Manager};

/// Links nobody has taken yet.
#[derive(Default)]
pub struct Waiting(Mutex<Vec<String>>);

pub fn is_mail_link(text: &str) -> bool {
    text.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
}

/// Links the user has opened. Without any, the app was only started again:
/// its window comes to the front.
pub fn opened(app: &tauri::AppHandle, links: Vec<String>) {
    let links: Vec<String> = links.into_iter().filter(|l| is_mail_link(l)).collect();
    let none = links.is_empty();
    app.state::<Waiting>()
        .0
        .lock()
        .expect("not poisoned")
        .extend(links);
    let Some(main) = app.get_webview_window("main") else {
        // Closed, while a message is still being written in its own window.
        // Not on this thread: it may be the one that makes windows.
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if app.get_webview_window("main").is_none()
                && let Err(e) = crate::main_window(&app, None)
            {
                eprintln!("cannot open the window: {e}");
            }
        });
        return;
    };
    #[cfg(desktop)]
    if none {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    let _ = none;
    let _ = main.emit("mail-links", ());
}

/// The page takes the links that wait.
#[tauri::command]
pub fn take_links(waiting: tauri::State<'_, Waiting>) -> Vec<String> {
    std::mem::take(&mut *waiting.0.lock().expect("not poisoned"))
}

/// Whether mail links open in Lalia, after making them do so with `set`.
/// Only on Linux, and only when Lalia is installed; otherwise it does not
/// know (`None`), and the system's settings are the place for it. Never
/// done by itself.
#[tauri::command]
pub async fn mail_program(set: bool) -> Result<Option<bool>, String> {
    #[cfg(target_os = "linux")]
    {
        tauri::async_runtime::spawn_blocking(move || linux::mail_program(set))
            .await
            .map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = set;
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::PathBuf;
    use std::process::Command;

    const KIND: &str = "x-scheme-handler/mailto";
    /// The desktop file, as the Arch package and as Tauri's packages name it.
    const NAMES: [&str; 2] = ["lalia.desktop", "Lalia.desktop"];

    fn installed() -> Option<&'static str> {
        let home = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")));
        let system = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let dirs: Vec<PathBuf> = home
            .into_iter()
            .chain(system.split(':').map(PathBuf::from))
            .collect();
        NAMES.into_iter().find(|n| {
            dirs.iter().any(|d| {
                std::fs::read_to_string(d.join("applications").join(n))
                    .is_ok_and(|text| text.contains(KIND))
            })
        })
    }

    fn xdg_mime(args: &[&str]) -> Result<String, String> {
        let out = Command::new("xdg-mime")
            .args(args)
            .output()
            .map_err(|e| format!("cannot run xdg-mime: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "xdg-mime: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn mail_program(set: bool) -> Result<Option<bool>, String> {
        let Some(name) = installed() else {
            return Ok(None);
        };
        if set {
            xdg_mime(&["default", name, KIND])?;
        }
        Ok(Some(xdg_mime(&["query", "default", KIND])? == name))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_mail_links() {
        for yes in ["mailto:a@b.c", "MAILTO:", "mailto:?subject=x"] {
            assert!(super::is_mail_link(yes), "{yes}");
        }
        for no in ["", "mail", "--help", "https://x", "æøåæøå", "file:///etc"] {
            assert!(!super::is_mail_link(no), "{no}");
        }
    }
}
