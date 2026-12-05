// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! `lalia dev bridge`: the development HTTP bridge (PLAN.md principle 3).
//!
//! It lets the UI run in an ordinary browser, so that it can be driven and
//! screenshotted by Playwright. It is a development tool behind the
//! `dev-bridge` feature and is left out of packaged builds.
//!
//! Safety: it listens on 127.0.0.1 only, answers only requests whose Host
//! header names that address (against DNS rebinding), and every API call
//! and asset needs the token made at start-up. The token is put into the
//! page the bridge serves, so only that page can use it; other web pages
//! cannot read it and cannot call the bridge.
//!
//! Routes:
//! - `POST /api` with header `x-lalia-token`: a JSON command, answered
//!   with the JSON reply.
//! - `GET /asset/<attachment/ID | thumb/NAME>?t=TOKEN`: attachment content
//!   and thumbnails.
//! - `GET /...`: the UI's files from `--static`, with the token added to
//!   `index.html`.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use lalia_core::Core;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const MAX_BODY: usize = 64 * 1024 * 1024;
const MAX_HEAD: usize = 64 * 1024;

struct State {
    core: Arc<Core>,
    token: String,
    port: u16,
    static_dir: Option<PathBuf>,
}

/// Start the bridge and serve until the process ends. Prints one line with
/// the URL (including the token) when ready.
pub async fn serve(core: Arc<Core>, port: u16, static_dir: Option<PathBuf>) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .context("cannot listen on 127.0.0.1")?;
    let port = listener.local_addr()?.port();
    let token = uuid::Uuid::new_v4().simple().to_string();
    if let Some(d) = &static_dir {
        anyhow::ensure!(
            d.join("index.html").is_file(),
            "{} has no index.html (run `pnpm build` in app/)",
            d.display()
        );
    }
    let state = Arc::new(State {
        core,
        token: token.clone(),
        port,
        static_dir,
    });
    println!("bridge http://127.0.0.1:{port}/ token {token}");
    loop {
        let (stream, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            let _ = handle(state, stream).await;
        });
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn query_param(&self, name: &str) -> Option<&str> {
        self.query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    }
}

async fn read_request(stream: &mut BufReader<TcpStream>) -> Result<Option<Request>> {
    let mut head = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        if stream.read(&mut byte).await? == 0 {
            return Ok(None);
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
        anyhow::ensure!(head.len() <= MAX_HEAD, "request head too large");
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let mut req = Request {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body: Vec::new(),
    };
    let len: usize = req
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    anyhow::ensure!(len <= MAX_BODY, "request body too large");
    req.body = vec![0; len];
    stream.read_exact(&mut req.body).await?;
    Ok(Some(req))
}

struct Out {
    status: &'static str,
    mime: String,
    body: Vec<u8>,
}

fn out(status: &'static str, mime: &str, body: impl Into<Vec<u8>>) -> Out {
    Out {
        status,
        mime: mime.to_owned(),
        body: body.into(),
    }
}

async fn handle(state: Arc<State>, stream: TcpStream) -> Result<()> {
    let mut stream = BufReader::new(stream);
    let Some(req) = read_request(&mut stream).await? else {
        return Ok(());
    };
    let resp = route(&state, &req).await;
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.mime,
        resp.body.len()
    );
    let s = stream.get_mut();
    s.write_all(head.as_bytes()).await?;
    if req.method != "HEAD" {
        s.write_all(&resp.body).await?;
    }
    s.flush().await?;
    Ok(())
}

async fn route(state: &State, req: &Request) -> Out {
    let host_ok = req.header("host").is_some_and(|h| {
        h == format!("127.0.0.1:{}", state.port) || h == format!("localhost:{}", state.port)
    });
    if !host_ok {
        return out("421 Misdirected Request", "text/plain", "wrong host");
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api") => {
            if req.header("x-lalia-token") != Some(state.token.as_str()) {
                return out("403 Forbidden", "text/plain", "bad token");
            }
            if !req
                .header("content-type")
                .is_some_and(|c| c.starts_with("application/json"))
            {
                return out("415 Unsupported Media Type", "text/plain", "JSON only");
            }
            let Ok(body) = std::str::from_utf8(&req.body) else {
                return out("400 Bad Request", "text/plain", "not UTF-8");
            };
            let reply = lalia_api::dispatch_json(&state.core, body).await;
            out("200 OK", "application/json", reply)
        }
        ("GET" | "HEAD", p) if p.starts_with("/asset/") => {
            if req.query_param("t") != Some(state.token.as_str()) {
                return out("403 Forbidden", "text/plain", "bad token");
            }
            match lalia_api::asset(&state.core, &p["/asset/".len()..]).await {
                Ok(a) => out("200 OK", &a.mime_type, a.data),
                Err(e) => out("404 Not Found", "text/plain", e.message),
            }
        }
        ("GET" | "HEAD", p) => serve_static(state, p),
        _ => out("405 Method Not Allowed", "text/plain", "method not allowed"),
    }
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn serve_static(state: &State, path: &str) -> Out {
    let Some(root) = &state.static_dir else {
        return out("404 Not Found", "text/plain", "no UI files (pass --static)");
    };
    let rel = Path::new(path.trim_start_matches('/'));
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return out("404 Not Found", "text/plain", "not found");
    }
    let mut file = root.join(rel);
    if path == "/" || !file.is_file() {
        // The UI routes inside one page.
        file = root.join("index.html");
    }
    let Ok(data) = std::fs::read(&file) else {
        return out("404 Not Found", "text/plain", "not found");
    };
    if file.file_name().is_some_and(|n| n == "index.html") {
        let html = String::from_utf8_lossy(&data).replacen(
            "<head>",
            &format!(
                "<head>\n<meta name=\"lalia-bridge-token\" content=\"{}\">",
                state.token
            ),
            1,
        );
        return out("200 OK", "text/html; charset=utf-8", html);
    }
    out("200 OK", mime_for(&file), data)
}
