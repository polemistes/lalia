// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! An SMTP server on 127.0.0.1 that accepts mail and keeps it in memory.
//! It never relays anything. Send tests deliver to it and inspect what
//! arrived.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// One delivered message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub mail_from: String,
    pub rcpt_to: Vec<String>,
    /// The message as sent, with dot-stuffing undone.
    pub data: Vec<u8>,
    /// The user name the client authenticated as, if any.
    pub auth_user: Option<String>,
}

#[derive(Default)]
struct Shared {
    deliveries: Mutex<Vec<Delivery>>,
    notify: Notify,
}

pub struct SmtpSink {
    pub host: String,
    pub port: u16,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

/// Required credentials. With `None`, any client may send without logging in.
pub type Credentials = Option<(String, String)>;

impl SmtpSink {
    pub async fn start(credentials: Credentials) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let creds = Arc::new(credentials);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let s = s.clone();
                let creds = creds.clone();
                tokio::spawn(async move {
                    let _ = session(stream, &s, &creds).await;
                });
            }
        });
        Ok(Self {
            host: "127.0.0.1".into(),
            port,
            shared,
            task,
        })
    }

    pub fn deliveries(&self) -> Vec<Delivery> {
        self.shared.deliveries.lock().expect("lock").clone()
    }

    /// Wait until at least `n` messages have arrived.
    pub async fn wait_for(&self, n: usize, timeout: Duration) -> Vec<Delivery> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.shared.notify.notified();
            let d = self.deliveries();
            if d.len() >= n || tokio::time::Instant::now() >= deadline {
                return d;
            }
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
    }
}

impl Drop for SmtpSink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.trim().bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buf = buf << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

fn angle_addr(arg: &str) -> String {
    let a = arg.trim();
    let a = a.split_whitespace().next().unwrap_or("");
    a.trim_start_matches('<').trim_end_matches('>').to_string()
}

async fn session(stream: TcpStream, shared: &Shared, creds: &Credentials) -> std::io::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    w.write_all(b"220 lalia-sink ESMTP test server\r\n").await?;
    let mut mail_from: Option<String> = None;
    let mut rcpt: Vec<String> = Vec::new();
    let mut auth_user: Option<String> = None;
    let mut line = String::new();

    async fn read_line(
        r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
        line: &mut String,
    ) -> std::io::Result<bool> {
        line.clear();
        Ok(r.read_line(line).await? > 0)
    }

    while read_line(&mut r, &mut line).await? {
        let cmdline = line.trim_end().to_string();
        let upper = cmdline.to_ascii_uppercase();
        let verb = upper.split_whitespace().next().unwrap_or("").to_string();
        match verb.as_str() {
            "EHLO" => {
                let mut resp = String::from("250-lalia-sink\r\n");
                if creds.is_some() {
                    resp.push_str("250-AUTH PLAIN LOGIN\r\n");
                }
                resp.push_str("250-8BITMIME\r\n250-SMTPUTF8\r\n250-ENHANCEDSTATUSCODES\r\n250 SIZE 104857600\r\n");
                w.write_all(resp.as_bytes()).await?;
            }
            "HELO" => w.write_all(b"250 lalia-sink\r\n").await?,
            "AUTH" => {
                let Some((user, pass)) = creds else {
                    w.write_all(b"503 5.5.1 AUTH not available\r\n").await?;
                    continue;
                };
                let parts: Vec<&str> = cmdline.split_whitespace().collect();
                let mech = parts
                    .get(1)
                    .map(|m| m.to_ascii_uppercase())
                    .unwrap_or_default();
                let (u, p) = match mech.as_str() {
                    "PLAIN" => {
                        let resp = match parts.get(2) {
                            Some(x) => x.to_string(),
                            None => {
                                w.write_all(b"334 \r\n").await?;
                                read_line(&mut r, &mut line).await?;
                                line.trim().to_string()
                            }
                        };
                        let dec = b64_decode(&resp).unwrap_or_default();
                        let f: Vec<&[u8]> = dec.split(|&b| b == 0).collect();
                        if f.len() == 3 {
                            (
                                String::from_utf8_lossy(f[1]).into_owned(),
                                String::from_utf8_lossy(f[2]).into_owned(),
                            )
                        } else {
                            (String::new(), String::new())
                        }
                    }
                    "LOGIN" => {
                        let u = match parts.get(2) {
                            Some(x) => x.to_string(),
                            None => {
                                w.write_all(b"334 VXNlcm5hbWU6\r\n").await?;
                                read_line(&mut r, &mut line).await?;
                                line.trim().to_string()
                            }
                        };
                        w.write_all(b"334 UGFzc3dvcmQ6\r\n").await?;
                        read_line(&mut r, &mut line).await?;
                        let p = line.trim().to_string();
                        (
                            String::from_utf8_lossy(&b64_decode(&u).unwrap_or_default())
                                .into_owned(),
                            String::from_utf8_lossy(&b64_decode(&p).unwrap_or_default())
                                .into_owned(),
                        )
                    }
                    _ => {
                        w.write_all(b"504 5.5.4 mechanism not supported\r\n")
                            .await?;
                        continue;
                    }
                };
                if &u == user && &p == pass {
                    auth_user = Some(u);
                    w.write_all(b"235 2.7.0 Authentication successful\r\n")
                        .await?;
                } else {
                    w.write_all(b"535 5.7.8 Authentication credentials invalid\r\n")
                        .await?;
                }
            }
            "MAIL" => {
                if creds.is_some() && auth_user.is_none() {
                    w.write_all(b"530 5.7.0 Authentication required\r\n")
                        .await?;
                    continue;
                }
                let arg = cmdline.split_once(':').map(|x| x.1).unwrap_or("");
                mail_from = Some(angle_addr(arg));
                rcpt.clear();
                w.write_all(b"250 2.1.0 OK\r\n").await?;
            }
            "RCPT" => {
                if mail_from.is_none() {
                    w.write_all(b"503 5.5.1 MAIL first\r\n").await?;
                    continue;
                }
                let arg = cmdline.split_once(':').map(|x| x.1).unwrap_or("");
                rcpt.push(angle_addr(arg));
                w.write_all(b"250 2.1.5 OK\r\n").await?;
            }
            "DATA" => {
                if mail_from.is_none() || rcpt.is_empty() {
                    w.write_all(b"503 5.5.1 RCPT first\r\n").await?;
                    continue;
                }
                w.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await?;
                let mut data = Vec::new();
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    if r.read_until(b'\n', &mut buf).await? == 0 {
                        return Ok(());
                    }
                    if buf == b".\r\n" || buf == b".\n" {
                        break;
                    }
                    let l = if buf.starts_with(b"..") {
                        &buf[1..]
                    } else {
                        &buf[..]
                    };
                    data.extend_from_slice(l);
                }
                shared.deliveries.lock().expect("lock").push(Delivery {
                    mail_from: mail_from.take().unwrap_or_default(),
                    rcpt_to: std::mem::take(&mut rcpt),
                    data,
                    auth_user: auth_user.clone(),
                });
                shared.notify.notify_waiters();
                w.write_all(b"250 2.0.0 OK queued\r\n").await?;
            }
            "RSET" => {
                mail_from = None;
                rcpt.clear();
                w.write_all(b"250 2.0.0 OK\r\n").await?;
            }
            "NOOP" => w.write_all(b"250 2.0.0 OK\r\n").await?,
            "QUIT" => {
                w.write_all(b"221 2.0.0 Bye\r\n").await?;
                return Ok(());
            }
            _ => w.write_all(b"502 5.5.2 Command not recognized\r\n").await?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn chat(stream: &mut TcpStream, send: &str) -> String {
        if !send.is_empty() {
            stream.write_all(send.as_bytes()).await.unwrap();
        }
        let mut buf = vec![0u8; 4096];
        let n = stream.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[tokio::test]
    async fn accepts_mail_with_auth() {
        let sink = SmtpSink::start(Some(("u".into(), "p".into())))
            .await
            .unwrap();
        let mut s = TcpStream::connect((sink.host.as_str(), sink.port))
            .await
            .unwrap();
        assert!(chat(&mut s, "").await.starts_with("220"));
        assert!(
            chat(&mut s, "EHLO test\r\n")
                .await
                .contains("AUTH PLAIN LOGIN")
        );
        assert!(
            chat(&mut s, "MAIL FROM:<a@example.org>\r\n")
                .await
                .starts_with("530")
        );
        // \0u\0x : wrong password
        assert!(
            chat(&mut s, "AUTH PLAIN AHUAeA==\r\n")
                .await
                .starts_with("535")
        );
        // \0u\0p
        assert!(
            chat(&mut s, "AUTH PLAIN AHUAcA==\r\n")
                .await
                .starts_with("235")
        );
        assert!(
            chat(&mut s, "MAIL FROM:<a@example.org> SIZE=100\r\n")
                .await
                .starts_with("250")
        );
        assert!(
            chat(&mut s, "RCPT TO:<b@example.net>\r\n")
                .await
                .starts_with("250")
        );
        assert!(chat(&mut s, "DATA\r\n").await.starts_with("354"));
        assert!(
            chat(&mut s, "Subject: x\r\n\r\n..leading dot\r\n.\r\n")
                .await
                .starts_with("250")
        );
        assert!(chat(&mut s, "QUIT\r\n").await.starts_with("221"));
        let d = sink.wait_for(1, Duration::from_secs(5)).await;
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].mail_from, "a@example.org");
        assert_eq!(d[0].rcpt_to, vec!["b@example.net"]);
        assert_eq!(d[0].data, b"Subject: x\r\n\r\n.leading dot\r\n");
        assert_eq!(d[0].auth_user.as_deref(), Some("u"));
    }
}
