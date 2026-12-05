// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The desktop app: a thin Tauri shell. The UI calls `dispatch` with a JSON
//! command, which goes to the core through `lalia_api`, the same way as
//! from the CLI. Attachment content and thumbnails are served over the
//! `lalia:` protocol. No logic lives here.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod smoke;

use std::sync::Arc;

use anyhow::Context;
use lalia_core::Core;
use tauri::http::{Response, StatusCode, header};
use tauri::{WebviewUrl, WebviewWindowBuilder};

struct AppState {
    core: Arc<Core>,
    /// Set only when the app was started for a self-check (see `smoke`).
    smoke: Option<smoke::Smoke>,
}

/// The one command: a JSON [`lalia_api::Command`] in, a JSON reply out.
#[tauri::command]
async fn dispatch(state: tauri::State<'_, AppState>, json: String) -> Result<String, String> {
    Ok(lalia_api::dispatch_json(&state.core, &json).await)
}

/// The end of a start-up self-check: keep the page's report and quit. Does
/// nothing unless the app was started for a self-check.
#[tauri::command]
fn smoke_report(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    report: String,
) -> Result<(), String> {
    let smoke = state.smoke.as_ref().ok_or("not a self-check run")?;
    let written = smoke.write(&report);
    app.exit(i32::from(written.is_err()));
    written.map_err(|e| e.to_string())
}

/// Open a web or mail link from a message in the system's handler. Only
/// http, https and mailto links; the URL is passed as one argument, never
/// through a shell.
fn open_external(url: &tauri::Url) {
    if !matches!(url.scheme(), "http" | "https" | "mailto") {
        return;
    }
    let u = url.as_str();
    #[cfg(target_os = "linux")]
    let cmd = std::process::Command::new("xdg-open").arg(u).spawn();
    #[cfg(target_os = "macos")]
    let cmd = std::process::Command::new("open").arg(u).spawn();
    #[cfg(target_os = "windows")]
    let cmd = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", u])
        .spawn();
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let cmd: std::io::Result<std::process::Child> = Err(std::io::ErrorKind::Unsupported.into());
    if let Err(e) = cmd {
        eprintln!("cannot open a link: {e}");
    }
}

fn open_core() -> anyhow::Result<Arc<Core>> {
    let dir = match std::env::var_os("LALIA_DATA_DIR") {
        Some(d) => d.into(),
        None => lalia_core::paths::default_data_dir().context("no data directory")?,
    };
    Ok(Arc::new(Core::open(&dir).with_context(|| {
        format!("cannot open {}", dir.display())
    })?))
}

fn main() -> anyhow::Result<()> {
    let core = open_core()?;
    let assets = core.clone();
    let smoke = smoke::Smoke::from_env();
    let smoke_script = smoke.as_ref().map(smoke::Smoke::script);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState { core, smoke })
        .register_asynchronous_uri_scheme_protocol("lalia", move |_ctx, request, responder| {
            let core = assets.clone();
            let path = request.uri().path().to_owned();
            tauri::async_runtime::spawn(async move {
                let response = match lalia_api::asset(&core, &path).await {
                    Ok(a) => Response::builder()
                        .header(header::CONTENT_TYPE, a.mime_type)
                        .header("X-Content-Type-Options", "nosniff")
                        .header(header::CACHE_CONTROL, "no-store")
                        .body(a.data),
                    Err(e) => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .header(header::CONTENT_TYPE, "text/plain")
                        .body(e.message.into_bytes()),
                };
                responder.respond(response.expect("valid response"));
            });
        })
        .invoke_handler(tauri::generate_handler![dispatch, smoke_report])
        .setup(move |app| {
            let mut window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()));
            if let Some(script) = smoke_script {
                window = window.initialization_script(script);
            }
            window
                .title("Lalia")
                .inner_size(1400.0, 900.0)
                .min_inner_size(800.0, 500.0)
                // Links in mail open in the system browser, never in the app.
                .on_navigation(|url| {
                    matches!(url.scheme(), "tauri" | "lalia" | "about" | "data")
                        || url.host_str() == Some("tauri.localhost")
                        || url.host_str() == Some("localhost")
                        || url.host_str() == Some("127.0.0.1")
                })
                .on_new_window(|url, _features| {
                    open_external(&url);
                    tauri::webview::NewWindowResponse::Deny
                })
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .context("the app stopped with an error")?;
    Ok(())
}
