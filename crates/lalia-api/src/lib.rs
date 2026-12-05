// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The one way into the core. The UI (over Tauri IPC or the dev HTTP bridge)
//! and the CLI send a [`Command`] to [`dispatch`] and get back a
//! [`Response`] or an [`ApiError`].
//!
//! The TypeScript types in `app/src/generated/` are produced from these types
//! by `cargo test` (ts-rs). Never edit them by hand.

mod types;

pub use types::*;

use std::sync::Arc;

use lalia_core::Core;

/// Run blocking core work (disk, database) off the async executor.
async fn blocking<T, F>(core: &Arc<Core>, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> lalia_core::Result<T> + Send + 'static,
{
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|e| ApiError {
            kind: ErrorKind::Internal,
            message: format!("task failed: {e}"),
        })?
        .map_err(Into::into)
}

/// Run one command against the core.
pub async fn dispatch(core: &Arc<Core>, cmd: Command) -> Result<Response, ApiError> {
    match cmd {
        Command::Ping => Ok(Response::Pong {
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }),
        Command::Status => Ok(Response::Status(
            blocking(core, |c| c.status()).await?.into(),
        )),
        Command::Import {
            path,
            kind,
            dry_run,
        } => {
            let opts = lalia_core::import::ImportOptions {
                kind: kind.map(Into::into),
                dry_run,
            };
            let report =
                blocking(core, move |c| c.import(std::path::Path::new(&path), &opts)).await?;
            Ok(Response::Import(report.into()))
        }
    }
}

/// Run a command given as JSON and return the [`Reply`] as JSON. Used by the
/// dev HTTP bridge and by `lalia api`.
pub async fn dispatch_json(core: &Arc<Core>, json: &str) -> String {
    let reply = match serde_json::from_str::<Command>(json) {
        Ok(cmd) => match dispatch(core, cmd).await {
            Ok(r) => Reply::Ok(r),
            Err(e) => Reply::Err(e),
        },
        Err(e) => Reply::Err(ApiError {
            kind: ErrorKind::InvalidInput,
            message: format!("invalid command: {e}"),
        }),
    };
    serde_json::to_string(&reply).unwrap_or_else(|e| {
        format!(r#"{{"err":{{"kind":"internal","message":"cannot encode reply: {e}"}}}}"#)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> (tempfile::TempDir, Arc<Core>) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::open(dir.path()).unwrap());
        (dir, core)
    }

    #[tokio::test]
    async fn ping_and_status() {
        let (_d, core) = core();
        assert!(matches!(
            dispatch(&core, Command::Ping).await.unwrap(),
            Response::Pong { .. }
        ));
        match dispatch(&core, Command::Status).await.unwrap() {
            Response::Status(s) => assert_eq!(s.messages, 0),
            r => panic!("unexpected {r:?}"),
        }
    }

    #[tokio::test]
    async fn json_round_trip() {
        let (_d, core) = core();
        let out = dispatch_json(&core, r#"{"cmd":"ping"}"#).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"]["type"], "pong");
        let out = dispatch_json(&core, r#"{"cmd":"no_such_thing"}"#).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["err"]["kind"], "invalid_input");
    }

    #[tokio::test]
    async fn import_dry_run_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        std::fs::write(&mbox, "From - Sat Dec  5 10:40:38 2026\nSubject: a\n\nb\n").unwrap();
        let cmd = serde_json::json!({"cmd": "import", "args": {"path": mbox, "dry_run": true}});
        let out = dispatch_json(&core, &cmd.to_string()).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"]["type"], "import", "{out}");
        assert_eq!(v["ok"]["data"]["imported"], 1);
        assert_eq!(v["ok"]["data"]["kind"], "mbox");
        assert_eq!(core.status().unwrap().messages, 0);
    }

    #[test]
    fn command_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&Command::Status).unwrap(),
            r#"{"cmd":"status"}"#
        );
    }
}
