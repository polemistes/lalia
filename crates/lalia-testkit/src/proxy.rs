// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! A TCP proxy on 127.0.0.1 that can refuse connections or cut them after a
//! number of bytes, to test offline queues and interrupted transfers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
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

pub struct FlakyProxy {
    pub port: u16,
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
        let (m, c, k) = (mode.clone(), connections.clone(), cuts.clone());
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                c.fetch_add(1, Ordering::SeqCst);
                let mode = *m.lock().expect("lock");
                let cuts = k.clone();
                tokio::spawn(async move {
                    match mode {
                        ProxyMode::Refuse => drop(client),
                        ProxyMode::Pass => {
                            let _ = relay(client, target_port, u64::MAX, cuts).await;
                        }
                        ProxyMode::CutAfter(n) => {
                            let _ = relay(client, target_port, n, cuts).await;
                        }
                    }
                });
            }
        });
        Ok(Self {
            port,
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

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    /// Connections cut so far.
    pub fn cuts(&self) -> usize {
        self.cuts.load(Ordering::SeqCst)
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
) -> std::io::Result<()> {
    let server = TcpStream::connect(("127.0.0.1", target_port)).await?;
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
    let up = async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = cr.read(&mut buf).await?;
            if n == 0 {
                return Ok::<bool, std::io::Error>(false);
            }
            let ok = take(&b1, n);
            sw.write_all(&buf[..ok]).await?;
            if ok < n {
                return Ok(true);
            }
        }
    };
    let b2 = budget.clone();
    let down = async move {
        let mut buf = vec![0u8; 16 * 1024];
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
    };
    if cut {
        cuts.fetch_add(1, Ordering::SeqCst);
    }
    Ok(())
}
