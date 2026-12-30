// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! One running app for each data directory. Started again, Lalia hands its
//! mail links to the one that runs, which opens them or comes to the front,
//! and ends.
//!
//! The first holds a lock on a file in the data directory for as long as it
//! runs; the system lets go of it however the app ends. It listens on a
//! socket beside it (on Windows a named pipe), which only the user can write
//! to. All that can be asked for is to open mail links, and a link only
//! opens a message for the user to look at. Not Tauri's plugin for this: it
//! brings back zbus 5 (see Cargo.toml).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

/// The most that is read from another start.
const MOST: u64 = 256 * 1024;
const ANSWER: &[u8] = b"ok\n";

pub enum Start {
    /// This is the app that runs now. `None` when others cannot reach it.
    First(Option<Instance>),
    /// Another one runs, and has been given what this one was started with.
    HandedOver,
}

pub struct Instance {
    lock: File,
    server: imp::Server,
}

/// Find out whether Lalia runs on this data directory already.
pub fn start(dir: &Path, links: &[String]) -> Start {
    let Ok(lock) = std::fs::create_dir_all(dir).and_then(|()| File::create(dir.join("app.lock")))
    else {
        // The directory cannot be used; opening it says why.
        return Start::First(None);
    };
    if lock.try_lock().is_err() {
        // The other may only just have started.
        for _ in 0..50 {
            if hand_over(dir, links).is_ok() {
                return Start::HandedOver;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        eprintln!("another Lalia is running and does not answer");
        return Start::First(None);
    }
    match imp::Server::open(dir) {
        Ok(server) => Start::First(Some(Instance { lock, server })),
        Err(e) => {
            eprintln!("cannot listen for other starts of Lalia: {e}");
            Start::First(None)
        }
    }
}

fn hand_over(dir: &Path, links: &[String]) -> std::io::Result<()> {
    let mut to = imp::connect(dir)?;
    let mut line = serde_json::to_vec(links).expect("strings encode");
    line.push(b'\n');
    to.write_all(&line)?;
    let mut answer = [0; ANSWER.len()];
    to.read_exact(&mut answer)?;
    Ok(())
}

/// Read what another start asks for, and answer it.
fn answer(mut from: impl Read + Write) -> std::io::Result<Vec<String>> {
    let mut line = Vec::new();
    BufReader::new((&mut from).take(MOST)).read_until(b'\n', &mut line)?;
    let links: Vec<String> = serde_json::from_slice(&line)?;
    from.write_all(ANSWER)?;
    from.flush()?;
    Ok(links)
}

impl Instance {
    /// Call `then` with the links of every later start, for as long as the
    /// app runs.
    pub fn listen(self, then: impl Fn(Vec<String>) + Send + 'static) {
        std::thread::spawn(move || {
            // Held until the app ends.
            let _lock = self.lock;
            self.server.each(|conn| match answer(conn) {
                Ok(links) => then(links),
                Err(e) => eprintln!("another start of Lalia was not understood: {e}"),
            });
        });
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    const WAIT: Option<Duration> = Some(Duration::from_secs(5));

    pub struct Server(UnixListener);

    impl Server {
        pub fn open(dir: &Path) -> std::io::Result<Server> {
            let path = dir.join("app.sock");
            // Left by one that has ended: this one has the lock.
            let _ = std::fs::remove_file(&path);
            let server = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Server(server))
        }

        pub fn each(&self, mut f: impl FnMut(UnixStream)) {
            for conn in self.0.incoming().flatten() {
                if conn.set_read_timeout(WAIT).is_ok() && conn.set_write_timeout(WAIT).is_ok() {
                    f(conn);
                }
            }
        }
    }

    pub fn connect(dir: &Path) -> std::io::Result<UnixStream> {
        let to = UnixStream::connect(dir.join("app.sock"))?;
        to.set_read_timeout(WAIT)?;
        to.set_write_timeout(WAIT)?;
        Ok(to)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    /// Pipes have names of their own, so the directory is part of it.
    fn name(dir: &Path) -> String {
        let mut h = DefaultHasher::new();
        dir.canonicalize()
            .unwrap_or_else(|_| dir.to_path_buf())
            .hash(&mut h);
        format!(r"\\.\pipe\lalia-{:016x}", h.finish())
    }

    pub struct Server {
        runtime: tokio::runtime::Runtime,
        first: NamedPipeServer,
        name: String,
    }

    /// One connection, read to the end of its line and answered at once.
    pub struct Conn<'a> {
        runtime: &'a tokio::runtime::Runtime,
        pipe: NamedPipeServer,
    }

    impl Read for Conn<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), self.pipe.read(buf)).await?
            })
        }
    }

    impl Write for Conn<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.runtime.block_on(self.pipe.write(buf))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.runtime.block_on(self.pipe.flush())
        }
    }

    impl Server {
        pub fn open(dir: &Path) -> std::io::Result<Server> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let name = name(dir);
            // Windows lets only the user, administrators and the system
            // write to it, and nobody from another machine.
            let first = runtime
                .block_on(async { ServerOptions::new().first_pipe_instance(true).create(&name) })?;
            Ok(Server {
                runtime,
                first,
                name,
            })
        }

        pub fn each(self, mut f: impl FnMut(Conn)) {
            let Server {
                runtime,
                first,
                name,
            } = self;
            let mut next = first;
            loop {
                let connected = runtime.block_on(next.connect());
                // The next one can connect while this one is answered.
                let after = runtime.block_on(async { ServerOptions::new().create(&name) });
                if connected.is_ok() {
                    f(Conn {
                        runtime: &runtime,
                        pipe: next,
                    });
                }
                match after {
                    Ok(p) => next = p,
                    Err(e) => {
                        eprintln!("cannot listen for other starts of Lalia any more: {e}");
                        return;
                    }
                }
            }
        }
    }

    pub fn connect(dir: &Path) -> std::io::Result<File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name(dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_second_start_hands_its_links_over() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("data");
        let Start::First(Some(first)) = start(&dir, &[]) else {
            panic!("not the first");
        };
        let (tx, rx) = mpsc::channel();
        first.listen(move |links| tx.send(links).unwrap());
        for links in [
            vec![],
            vec!["mailto:anna@example.org?subject=Bl%C3%A5b%C3%A6r\n".to_string()],
            vec!["a".into(), "b".into()],
        ] {
            assert!(matches!(start(&dir, &links), Start::HandedOver));
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), links);
        }
        // Another data directory has a Lalia of its own.
        let other = dir.join("other");
        assert!(matches!(start(&other, &[]), Start::First(Some(_))));
    }

    #[test]
    fn what_one_left_behind_is_in_nobodys_way() {
        let dir = tempfile::tempdir().unwrap();
        // Not taken into use: it ends when it is dropped, as a crash does.
        let Start::First(Some(first)) = start(dir.path(), &[]) else {
            panic!("not the first");
        };
        drop(first);
        assert!(dir.path().join("app.lock").exists());
        assert!(matches!(start(dir.path(), &[]), Start::First(Some(_))));
    }

    #[cfg(unix)]
    #[test]
    fn nonsense_is_refused_and_the_next_is_heard() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let Start::First(Some(first)) = start(dir.path(), &[]) else {
            panic!("not the first");
        };
        let (tx, rx) = mpsc::channel();
        first.listen(move |links| tx.send(links).unwrap());
        let socket = dir.path().join("app.sock");
        let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        for wrong in ["rm -rf\n", "{\"links\": 1}\n", ""] {
            let mut c = imp::connect(dir.path()).unwrap();
            c.write_all(wrong.as_bytes()).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            let mut got = Vec::new();
            let _ = c.read_to_end(&mut got);
            assert_eq!(got, b"");
        }
        assert!(matches!(
            start(dir.path(), &["mailto:x@y.z".into()]),
            Start::HandedOver
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            ["mailto:x@y.z"]
        );
    }
}
