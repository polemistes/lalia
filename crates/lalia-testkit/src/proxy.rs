// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! A TCP proxy on 127.0.0.1 that can refuse connections or cut them after a
//! number of bytes, to test offline queues and interrupted transfers. It
//! also remembers the lines a client sends, to count IMAP commands, can make
//! a server look like one that does not take new keywords, and can cut the
//! connections that are open, like a network that goes away.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMode {
    /// Forward everything.
    Pass,
    /// Accept and close at once, like a server that is down.
    Refuse,
    /// Forward, but close a connection once this many bytes have gone in
    /// either direction (counted per connection).
    CutAfter(u64),
}

/// What a relay does besides forwarding.
#[derive(Clone, Default)]
struct Watch {
    /// Lines sent by clients.
    sent: Arc<Mutex<Vec<String>>>,
    /// Take `\*` out of PERMANENTFLAGS.
    no_new_keywords: Arc<AtomicBool>,
    /// Take IDLE out of what the server says it can do.
    no_idle: Arc<AtomicBool>,
    /// Told when the open connections are to be cut.
    cut_now: Arc<tokio::sync::Notify>,
    /// Connections open now.
    open: Arc<AtomicUsize>,
}

pub struct FlakyProxy {
    pub port: u16,
    watch: Watch,
    mode: Arc<Mutex<ProxyMode>>,
    connections: Arc<AtomicUsize>,
    cuts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl FlakyProxy {
    /// Start a proxy to `127.0.0.1:target_port`.
    pub async fn start(target_port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mode = Arc::new(Mutex::new(ProxyMode::Pass));
        let connections = Arc::new(AtomicUsize::new(0));
        let cuts = Arc::new(AtomicUsize::new(0));
        let watch = Watch::default();
        let (m, c, k, w) = (
            mode.clone(),
            connections.clone(),
            cuts.clone(),
            watch.clone(),
        );
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                c.fetch_add(1, Ordering::SeqCst);
                let mode = *m.lock().expect("lock");
                let cuts = k.clone();
                let watch = w.clone();
                tokio::spawn(async move {
                    match mode {
                        ProxyMode::Refuse => drop(client),
                        ProxyMode::Pass => {
                            let _ = relay(client, target_port, u64::MAX, cuts, watch).await;
                        }
                        ProxyMode::CutAfter(n) => {
                            let _ = relay(client, target_port, n, cuts, watch).await;
                        }
                    }
                });
            }
        });
        Ok(Self {
            port,
            watch,
            mode,
            connections,
            cuts,
            task,
        })
    }

    /// Change the mode for new connections.
    pub fn set_mode(&self, mode: ProxyMode) {
        *self.mode.lock().expect("lock") = mode;
    }

    /// Make the server look like one whose folders take no new keywords.
    pub fn refuse_new_keywords(&self, refuse: bool) {
        self.watch.no_new_keywords.store(refuse, Ordering::SeqCst);
    }

    /// Make the server look like one without IDLE.
    pub fn hide_idle(&self, hide: bool) {
        self.watch.no_idle.store(hide, Ordering::SeqCst);
    }

    /// The lines clients have sent since the last call, for counting
    /// commands.
    pub fn take_sent(&self) -> Vec<String> {
        std::mem::take(&mut *self.watch.sent.lock().expect("lock"))
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// Connections cut so far.
    pub fn cuts(&self) -> usize {
        self.cuts.load(Ordering::SeqCst)
    }

    /// Cut every connection that is open now.
    pub fn cut_open(&self) {
        self.watch.cut_now.notify_waiters();
    }

    /// Connections open now.
    pub fn open(&self) -> usize {
        self.watch.open.load(Ordering::SeqCst)
    }
}

impl Drop for FlakyProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay(
    client: TcpStream,
    target_port: u16,
    limit: u64,
    cuts: Arc<AtomicUsize>,
    watch: Watch,
) -> std::io::Result<()> {
    let server = TcpStream::connect(("127.0.0.1", target_port)).await?;
    // Counted as open until this function is left, however that happens.
    struct Open(Arc<AtomicUsize>);
    impl Drop for Open {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    watch.open.fetch_add(1, Ordering::SeqCst);
    let _open = Open(watch.open.clone());
    let cut_now = watch.cut_now.clone();
    let cut_now = cut_now.notified();
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();
    let budget = Arc::new(Mutex::new(limit));
    let take = |budget: &Mutex<u64>, n: usize| -> usize {
        let mut b = budget.lock().expect("lock");
        let allowed = (*b).min(n as u64) as usize;
        *b -= allowed as u64;
        allowed
    };
    let b1 = budget.clone();
    let sent = watch.sent.clone();
    let up = async move {
        let mut buf = vec![0u8; 16 * 1024];
        let mut line = Vec::new();
        loop {
            let n = cr.read(&mut buf).await?;
            if n == 0 {
                return Ok::<bool, std::io::Error>(false);
            }
            for b in &buf[..n] {
                if *b == b'\n' {
                    let text = String::from_utf8_lossy(&line).trim_end().to_string();
                    sent.lock().expect("lock").push(text);
                    line.clear();
                } else {
                    line.push(*b);
                }
            }
            let ok = take(&b1, n);
            sw.write_all(&buf[..ok]).await?;
            if ok < n {
                return Ok(true);
            }
        }
    };
    let b2 = budget.clone();
    let no_keywords = watch.no_new_keywords.load(Ordering::SeqCst);
    let no_idle = watch.no_idle.load(Ordering::SeqCst);
    let down = async move {
        let mut buf = vec![0u8; 16 * 1024];
        if no_keywords || no_idle {
            // Whole lines, so that the one to change is never split.
            let mut lines = tokio::io::BufReader::new(sr);
            let mut line = Vec::new();
            loop {
                line.clear();
                if lines.read_until(b'\n', &mut line).await? == 0 {
                    return Ok(false);
                }
                if no_keywords && line.starts_with(b"* OK [PERMANENTFLAGS") {
                    let text = String::from_utf8_lossy(&line).replace(" \\*)", ")");
                    line = text.into_bytes();
                }
                if no_idle && line.starts_with(b"* CAPABILITY") {
                    let text = String::from_utf8_lossy(&line).replace(" IDLE", "");
                    line = text.into_bytes();
                }
                cw.write_all(&line).await?;
            }
        }
        loop {
            let n = sr.read(&mut buf).await?;
            if n == 0 {
                return Ok::<bool, std::io::Error>(false);
            }
            let ok = take(&b2, n);
            cw.write_all(&buf[..ok]).await?;
            if ok < n {
                return Ok(true);
            }
        }
    };
    // When either side ends (or the budget runs out), drop both: the
    // connection is closed in both directions.
    let cut = tokio::select! {
        r = up => r.unwrap_or(false),
        r = down => r.unwrap_or(false),
        _ = cut_now => true,
    };
    if cut {
        cuts.fetch_add(1, Ordering::SeqCst);
    }
    Ok(())
}
