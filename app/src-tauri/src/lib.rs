// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The app: a thin Tauri shell, for the desktop and for Android. The UI
//! calls `dispatch` with a JSON command, which goes to the core through
//! `lalia_api`, the same way as from the CLI. Attachment content and
//! thumbnails are served over the `lalia:` protocol, and new mail is shown
//! as a desktop notification. On the desktop, each message being written
//! has a window of its own. Started again, it passes what it was started
//! with to the one that runs. No logic lives here.

mod files;
#[cfg(desktop)]
mod instance;
mod links;
mod smoke;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use lalia_core::Core;
use tauri::http::{Response, StatusCode, header};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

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

/// Show a desktop notification, for new mail: the core decides whether
/// there is anything to announce, this shows it. Answers whether it was
/// shown; where it was not (Android, a desktop without a notification
/// service, and during a self-check, which must not disturb the desktop),
/// the page shows a notice of its own.
#[tauri::command]
async fn notify(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    title: String,
    body: String,
) -> Result<bool, String> {
    if state.smoke.is_some() {
        return Ok(false);
    }
    #[cfg(desktop)]
    {
        let identifier = app.config().identifier.clone();
        // On a thread of its own: talking to the notification service
        // blocks until it has answered, and its D-Bus client must not wait
        // on a thread of the async runtime.
        let shown = tauri::async_runtime::spawn_blocking(move || {
            std::thread::spawn(move || notify_desktop(&identifier, &title, &body)).join()
        })
        .await;
        Ok(matches!(shown, Ok(Ok(true))))
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, title, body);
        Ok(false)
    }
}

/// A window of the app, showing the page at `address`.
fn app_window<'a, M: Manager<tauri::Wry>>(
    manager: &'a M,
    label: &str,
    address: &str,
) -> WebviewWindowBuilder<'a, tauri::Wry, M> {
    let window = WebviewWindowBuilder::new(manager, label, WebviewUrl::App(address.into()));
    let window = in_skin(window, manager);
    // Tauri's handler for dropped files takes every drag on these systems,
    // also those within the app (people dragged to a message). Without it
    // the page gets them all, and reads dropped files itself.
    #[cfg(any(windows, target_os = "macos"))]
    let window = window.disable_drag_drop_handler();
    let app = manager.app_handle().clone();
    #[cfg(desktop)]
    let window = window.on_new_window({
        let app = app.clone();
        move |url, _features| {
            if url.scheme() == "mailto" {
                links::opened(&app, vec![url.into()]);
            } else {
                open_external(&url);
            }
            tauri::webview::NewWindowResponse::Deny
        }
    });
    // Links in mail open in the system browser, never in the app; mail
    // links in a message to write.
    window.on_navigation(move |url| {
        if url.scheme() == "mailto" {
            links::opened(&app, vec![url.to_string()]);
            return false;
        }
        matches!(url.scheme(), "tauri" | "lalia" | "about" | "data")
            || url.host_str() == Some("tauri.localhost")
            || url.host_str() == Some("localhost")
            || url.host_str() == Some("127.0.0.1")
    })
}

/// The skin from the first moment: the colour of the window before the page
/// is there, and for the page what it would remember from the last time
/// (`app/public/skin.js`).
fn in_skin<'a, M: Manager<tauri::Wry>>(
    window: WebviewWindowBuilder<'a, tauri::Wry, M>,
    manager: &M,
) -> WebviewWindowBuilder<'a, tauri::Wry, M> {
    let Some(settings) = manager
        .try_state::<AppState>()
        .and_then(|s| s.core.settings().ok())
    else {
        return window;
    };
    let window = window.initialization_script(remember_skin(&settings));
    match settings.skin.background() {
        Some((r, g, b)) => window.background_color(tauri::window::Color(r, g, b, 255)),
        None => window,
    }
}

fn remember_skin(settings: &lalia_core::settings::Settings) -> String {
    let worn = serde_json::json!({
        "skin": settings.skin,
        "screen_effects": settings.screen_effects,
    });
    // The text of a JSON string is a JavaScript one too.
    let worn = serde_json::Value::from(worn.to_string());
    format!(r#"try {{ localStorage.setItem("skin", {worn}) }} catch {{}}"#)
}

/// The main window. The script is that of a self-check.
fn main_window<M: Manager<tauri::Wry>>(manager: &M, script: Option<String>) -> tauri::Result<()> {
    let mut window = app_window(manager, "main", "index.html");
    if let Some(script) = script {
        window = window.initialization_script(script);
    }
    #[cfg(desktop)]
    {
        window = window
            .title("Lalia")
            .inner_size(1400.0, 900.0)
            .min_inner_size(800.0, 500.0);
    }
    window.build().map(|_| ())
}

/// Open a window for writing a message. `request` says what to write, in
/// the form the page puts it in its own address (`#compose=...`). Any
/// number can be open at once.
#[tauri::command]
async fn open_compose(app: tauri::AppHandle, request: String) -> Result<(), String> {
    #[cfg(desktop)]
    {
        use std::sync::atomic::{AtomicU32, Ordering};
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let label = format!("compose-{}", OPENED.fetch_add(1, Ordering::Relaxed) + 1);
        app_window(&app, &label, &format!("index.html#compose={request}"))
            .title("New message")
            .inner_size(780.0, 720.0)
            .min_inner_size(420.0, 360.0)
            // The page names the message in its title.
            .on_document_title_changed(|window, title| {
                let _ = window.set_title(&title);
            })
            .build()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, request);
        Err("this device has no windows".into())
    }
}

/// Text for a notification on Linux and the BSDs, where the body may hold
/// markup: mail subjects must not be read as such.
#[cfg(any(test, all(unix, not(target_os = "macos"), not(target_os = "android"))))]
fn plain_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Whether the notification was handed to the system.
#[cfg(desktop)]
fn notify_desktop(identifier: &str, title: &str, body: &str) -> bool {
    let mut n = notify_rust::Notification::new();
    n.summary(title);
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = identifier;
        n.body(&plain_markup(body))
            .appname("Lalia")
            .icon("lalia-app");
    }
    #[cfg(target_os = "macos")]
    {
        n.body(body);
        // Fails when it is already set, which is fine.
        let _ = notify_rust::set_application(identifier);
    }
    #[cfg(windows)]
    {
        n.body(body);
        // Windows shows a notification under an application id only
        // for an installed app (the installer registers the id).
        let installed = std::env::current_exe().ok().is_some_and(|exe| {
            let dir = exe.parent().map(|d| d.display().to_string());
            !dir.is_some_and(|d| d.ends_with("\\target\\debug") || d.ends_with("\\target\\release"))
        });
        if installed {
            n.app_id(identifier);
        }
    }
    match n.show() {
        Ok(_) => true,
        Err(e) => {
            eprintln!("cannot show a notification: {e}");
            false
        }
    }
}

/// Open a web link from a message in the system's browser. Only http and
/// https links; the URL is passed as one argument, never
/// through a shell.
#[cfg(desktop)]
fn open_external(url: &tauri::Url) {
    if !matches!(url.scheme(), "http" | "https") {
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

/// Where the data lives: `$LALIA_DATA_DIR`, the platform's data directory
/// on the desktop (the same as for the command line), and the app's own
/// storage on Android.
#[cfg(desktop)]
fn data_dir() -> anyhow::Result<PathBuf> {
    match std::env::var_os("LALIA_DATA_DIR").filter(|d| !d.is_empty()) {
        Some(d) => Ok(d.into()),
        None => lalia_core::paths::default_data_dir().context("no data directory"),
    }
}
#[cfg(mobile)]
fn data_dir(app: &tauri::App) -> anyhow::Result<PathBuf> {
    app.path()
        .app_data_dir()
        .map(|d| d.join("lalia"))
        .context("no data directory")
}

/// Start the app (the desktop's `main`).
pub fn try_run() -> anyhow::Result<()> {
    // Mail links come as arguments, from the desktop entry and from the
    // registry on Windows. macOS and Android have their own way (below).
    #[cfg(desktop)]
    let (dir, given, instance) = {
        let given: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| links::is_mail_link(a))
            .collect();
        let dir = data_dir()?;
        match instance::start(&dir, &given) {
            instance::Start::HandedOver => return Ok(()),
            instance::Start::First(i) => (dir, given, i),
        }
    };
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_fs::init());
    builder
        .manage(links::Waiting::default())
        .register_asynchronous_uri_scheme_protocol("lalia", move |ctx, request, responder| {
            let core = ctx
                .app_handle()
                .try_state::<AppState>()
                .map(|s| s.core.clone());
            let path = request.uri().path().to_owned();
            tauri::async_runtime::spawn(async move {
                let response = match core {
                    None => Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Vec::new()),
                    Some(core) => match lalia_api::asset(&core, &path).await {
                        Ok(a) => Response::builder()
                            .header(header::CONTENT_TYPE, a.mime_type)
                            .header("X-Content-Type-Options", "nosniff")
                            .header(header::CACHE_CONTROL, "no-store")
                            .body(a.data),
                        Err(e) => Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .header(header::CONTENT_TYPE, "text/plain")
                            .body(e.message.into_bytes()),
                    },
                };
                responder.respond(response.expect("valid response"));
            });
        })
        .invoke_handler(tauri::generate_handler![
            dispatch,
            smoke_report,
            notify,
            open_compose,
            links::take_links,
            links::mail_program,
            files::pick,
            files::save_attachment_as
        ])
        .setup(move |app| {
            #[cfg(mobile)]
            let dir = data_dir(app)?;
            let core = Arc::new(
                Core::open(&dir).with_context(|| format!("cannot open {}", dir.display()))?,
            );
            let smoke = smoke::Smoke::from_env().or_else(|| smoke::Smoke::from_request(&dir));
            let smoke_script = smoke.as_ref().map(smoke::Smoke::script);
            app.manage(AppState { core, smoke });
            main_window(app, smoke_script)?;
            #[cfg(desktop)]
            {
                if !given.is_empty() {
                    links::opened(app.handle(), given);
                }
                if let Some(i) = instance {
                    let app = app.handle().clone();
                    i.listen(move |given| links::opened(&app, given));
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .context("cannot start the app")?
        .run(|_app, _event| {
            #[cfg(any(target_os = "macos", target_os = "android"))]
            if let tauri::RunEvent::Opened { urls } = _event {
                links::opened(_app, urls.into_iter().map(String::from).collect());
            }
        });
    Ok(())
}

/// The entry point on Android.
#[cfg(mobile)]
#[tauri::mobile_entry_point]
pub fn run() {
    if let Err(e) = try_run() {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notification_text_is_not_markup() {
        assert_eq!(
            super::plain_markup("<b>Sale</b> & more"),
            "&lt;b&gt;Sale&lt;/b&gt; &amp; more"
        );
    }

    /// The window has the colour of the skin before the page is there, and
    /// the page is told the skin.
    #[test]
    fn windows_open_in_the_skin() {
        use lalia_core::settings::{Settings, Skin};
        let css = include_str!("../../src/skins.css");
        let amber = css.split_once(r#"[data-skin="amber"]"#).expect("Amber").1;
        let bg = amber.split_once("--bg: ").expect("its background").1;
        let (r, g, b) = Skin::Amber.background().expect("a colour");
        assert_eq!(&bg[..8], format!("#{r:02x}{g:02x}{b:02x};"));
        let s = Settings {
            skin: Skin::Amber,
            ..Default::default()
        };
        assert_eq!(
            super::remember_skin(&s),
            r#"try { localStorage.setItem("skin", "{\"screen_effects\":false,\"skin\":\"amber\"}") } catch {}"#
        );
    }

    /// Android takes the app's version from tauri.conf.json only (the
    /// desktop bundles from Cargo.toml), so the two must agree, and the
    /// UI's package.json with them.
    #[test]
    fn versions_agree() {
        let cargo = env!("CARGO_PKG_VERSION");
        for (file, text) in [
            ("tauri.conf.json", include_str!("../tauri.conf.json")),
            ("package.json", include_str!("../../package.json")),
        ] {
            let v: serde_json::Value = serde_json::from_str(text).expect("valid JSON");
            assert_eq!(v["version"].as_str(), Some(cargo), "version in {file}");
        }
    }
}
