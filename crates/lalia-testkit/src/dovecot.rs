// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! A private Dovecot 2.4 IMAP server for tests, running as the current user
//! on 127.0.0.1 with its own configuration, users and mail in a temporary
//! directory. Nothing outside that directory is touched.
//!
//! Tests that need it call [`Dovecot::start_or_skip`]. Without Dovecot 2.4 on
//! the machine the test is skipped, unless `LALIA_REQUIRE_DOVECOT=1` is set
//! (as in CI), in which case it fails.

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

pub struct Dovecot {
    pub host: String,
    pub port: u16,
    /// Port for IMAP over TLS, when started with a certificate.
    pub tls_port: Option<u16>,
    dir: tempfile::TempDir,
    run_dir: tempfile::TempDir,
    conf: PathBuf,
    child: Option<Child>,
}

/// A self-signed certificate for a test server.
#[derive(Debug, Clone)]
pub struct TestCert {
    pub cert_pem: String,
    pub key_pem: String,
    /// The certificate in DER form, for computing its fingerprint.
    pub der: Vec<u8>,
    /// The private key, PKCS#8 DER.
    pub key_der: Vec<u8>,
}

impl TestCert {
    /// A new certificate for `localhost` and `127.0.0.1`.
    pub fn generate() -> Result<Self> {
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()])?;
        Ok(Self {
            cert_pem: ck.cert.pem(),
            key_pem: ck.signing_key.serialize_pem(),
            der: ck.cert.der().to_vec(),
            key_der: ck.signing_key.serialize_der(),
        })
    }
}

/// A test user. Passwords are plain text in the server's passwd file; they
/// exist only for the life of the test.
#[derive(Debug, Clone)]
pub struct User {
    pub name: String,
    pub password: String,
}

impl User {
    pub fn new(name: &str, password: &str) -> Self {
        Self {
            name: name.into(),
            password: password.into(),
        }
    }
}

fn command_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The installed Dovecot version, if it is 2.4 or newer.
pub fn version() -> Option<String> {
    let v = command_output("dovecot", &["--version"])?;
    let num = v.split_whitespace().next()?;
    let mut it = num.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
    let (major, minor) = (it.next()?, it.next()?);
    (major > 2 || (major == 2 && minor >= 4)).then(|| num.to_string())
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Unix socket paths are limited to about 100 bytes, so the socket directory
/// must have a short path.
fn short_temp_dir() -> Result<tempfile::TempDir> {
    let base = std::env::temp_dir();
    let base = if base.as_os_str().len() > 40 {
        PathBuf::from("/tmp")
    } else {
        base
    };
    Ok(tempfile::Builder::new().prefix("ldv").tempdir_in(base)?)
}

impl Dovecot {
    /// Start a server for the test, or return `None` (and print why) if
    /// Dovecot 2.4 is not installed and `LALIA_REQUIRE_DOVECOT` is not set.
    pub fn start_or_skip(users: &[User]) -> Option<Self> {
        Self::start_or_skip_with(users, None)
    }

    /// Like [`Dovecot::start_or_skip`], also serving IMAP over TLS (and
    /// STARTTLS on the plain port) with the given certificate.
    pub fn start_or_skip_with(users: &[User], tls: Option<&TestCert>) -> Option<Self> {
        if version().is_none() {
            if std::env::var_os("LALIA_REQUIRE_DOVECOT").is_some() {
                panic!("LALIA_REQUIRE_DOVECOT is set but Dovecot 2.4 was not found");
            }
            eprintln!("skipping: Dovecot 2.4 not found");
            return None;
        }
        Some(Self::start_with(users, tls).expect("start Dovecot"))
    }

    pub fn start(users: &[User]) -> Result<Self> {
        Self::start_with(users, None)
    }

    pub fn start_with(users: &[User], tls: Option<&TestCert>) -> Result<Self> {
        let mut last_err = None;
        // A free port can be taken by someone else before Dovecot binds it;
        // retry a few times.
        for _ in 0..5 {
            match Self::try_start(users, tls) {
                Ok(d) => return Ok(d),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.expect("at least one attempt"))
    }

    fn try_start(users: &[User], tls: Option<&TestCert>) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("lalia-dovecot").tempdir()?;
        let run_dir = short_temp_dir()?;
        let port = free_port()?;
        let tls_port = match tls {
            Some(_) => Some(free_port()?),
            None => None,
        };
        let user = command_output("id", &["-un"]).context("id -un")?;
        let group = command_output("id", &["-gn"]).context("id -gn")?;
        let uid = command_output("id", &["-u"]).context("id -u")?;
        let gid = command_output("id", &["-g"]).context("id -g")?;
        let d = dir.path();
        fs::create_dir_all(d.join("state"))?;
        fs::create_dir_all(d.join("home"))?;
        let mut passwd = String::new();
        for u in users {
            if u.name.contains([':', '/', '\n']) || u.password.contains([':', '\n']) {
                bail!("bad test user name or password");
            }
            passwd.push_str(&format!(
                "{}:{{PLAIN}}{}:{uid}:{gid}::{}\n",
                u.name,
                u.password,
                d.join("home").join(&u.name).display()
            ));
        }
        fs::write(d.join("passwd"), passwd)?;
        let ssl = match tls {
            Some(cert) => {
                fs::write(d.join("cert.pem"), &cert.cert_pem)?;
                fs::write(d.join("key.pem"), &cert.key_pem)?;
                format!(
                    "ssl = yes\nssl_server_cert_file = {}\nssl_server_key_file = {}",
                    d.join("cert.pem").display(),
                    d.join("key.pem").display()
                )
            }
            None => "ssl = no".to_string(),
        };
        let template = include_str!("../../../tests/dovecot/dovecot.conf.in");
        let conf_text = template
            .replace("@BASE_DIR@", &run_dir.path().display().to_string())
            .replace("@DIR@", &d.display().to_string())
            .replace("@USER@", &user)
            .replace("@GROUP@", &group)
            .replace("@IMAP_PORT@", &port.to_string())
            .replace("@IMAPS_PORT@", &tls_port.unwrap_or(0).to_string())
            .replace("@SSL@", &ssl);
        let conf = d.join("dovecot.conf");
        fs::write(&conf, conf_text)?;
        let log = fs::File::create(d.join("stdout.log"))?;
        let child = Command::new("dovecot")
            .arg("-F")
            .arg("-c")
            .arg(&conf)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("spawn dovecot")?;
        let mut dv = Self {
            host: "127.0.0.1".into(),
            port,
            tls_port,
            dir,
            run_dir,
            conf,
            child: Some(child),
        };
        dv.wait_ready(Duration::from_secs(15))?;
        Ok(dv)
    }

    fn wait_ready(&mut self, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        loop {
            if let Some(child) = self.child.as_mut()
                && let Some(status) = child.try_wait()?
            {
                bail!("dovecot exited with {status}: {}", self.log());
            }
            if let Ok(s) = TcpStream::connect(("127.0.0.1", self.port)) {
                s.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut line = String::new();
                BufReader::new(&s).read_line(&mut line)?;
                if line.starts_with("* OK") {
                    return Ok(());
                }
                bail!("unexpected IMAP greeting");
            }
            if start.elapsed() > timeout {
                bail!("dovecot did not start in time: {}", self.log());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The server's log, for failure messages. It contains only test data.
    pub fn log(&self) -> String {
        let mut s = String::new();
        for f in ["dovecot.log", "stdout.log"] {
            if let Ok(t) = fs::read_to_string(self.dir.path().join(f)) {
                s.push_str(&t);
            }
        }
        s
    }

    /// The Maildir of a user, as Dovecot keeps it on disk.
    pub fn maildir(&self, user: &str) -> PathBuf {
        self.dir.path().join("home").join(user).join("Maildir")
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Run `doveadm` against this server, for test setup and inspection.
    pub fn doveadm(&self, args: &[&str]) -> Result<String> {
        let out = Command::new("doveadm")
            .arg("-c")
            .arg(&self.conf)
            .args(args)
            .output()?;
        if !out.status.success() {
            bail!(
                "doveadm {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Stop the server. Also done on drop.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = Command::new("doveadm")
                .arg("-c")
                .arg(&self.conf)
                .arg("stop")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if let Ok(Some(_)) = child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = &self.run_dir;
    }
}

impl Drop for Dovecot {
    fn drop(&mut self) {
        self.stop();
    }
}
