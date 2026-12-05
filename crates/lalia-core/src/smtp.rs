// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! A small SMTP submission client: TLS or STARTTLS on the same TLS code as
//! IMAP (so a pinned certificate works here too), AUTH PLAIN, LOGIN or
//! XOAUTH2, and refusal of partial delivery: if any recipient is refused,
//! nothing is sent.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::accounts::{Credentials, Security, ServerSettings, is_local_host};
use crate::imap::{COMMAND_TIMEOUT, ImapStream, tcp_connect, tls};
use crate::{Error, ErrorKind, Result};

/// EHLO name. An address literal, so that the machine's name is not sent.
const HELO_NAME: &str = "[127.0.0.1]";

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// One server reply: the code and the text of its lines.
#[derive(Debug)]
struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    fn text(&self) -> String {
        self.lines.join(" ")
    }
}

struct Conn {
    stream: BufReader<ImapStream>,
    /// EHLO keywords, upper case, with their parameters.
    caps: Vec<String>,
}

fn network(what: &str, e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Network, format!("SMTP {what}: {e}"))
}

impl Conn {
    async fn read_reply(&mut self, what: &str) -> Result<Reply> {
        let mut lines = Vec::new();
        loop {
            let mut buf = Vec::new();
            let n = tokio::time::timeout(COMMAND_TIMEOUT, self.stream.read_until(b'\n', &mut buf))
                .await
                .map_err(|_| network(what, "timed out"))?
                .map_err(|e| network(what, e))?;
            if n == 0 {
                return Err(network(what, "the server closed the connection"));
            }
            let line = String::from_utf8_lossy(&buf);
            let line = line.trim_end();
            if line.len() < 3 || !line.as_bytes()[..3].iter().all(u8::is_ascii_digit) {
                return Err(Error::new(
                    ErrorKind::Parse,
                    format!("SMTP {what}: unexpected reply"),
                ));
            }
            let code: u16 = line[..3].parse().expect("three digits");
            let more = line.as_bytes().get(3) == Some(&b'-');
            lines.push(line.get(4..).unwrap_or("").to_string());
            if !more {
                return Ok(Reply { code, lines });
            }
        }
    }

    async fn send_line(&mut self, line: &str, what: &str) -> Result<()> {
        let w = self.stream.get_mut();
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            w.write_all(line.as_bytes()).await?;
            w.write_all(b"\r\n").await?;
            w.flush().await
        })
        .await
        .map_err(|_| network(what, "timed out"))?
        .map_err(|e| network(what, e))
    }

    /// Send a command and require one of the `ok` codes.
    async fn command(&mut self, line: &str, what: &str, ok: &[u16]) -> Result<Reply> {
        self.send_line(line, what).await?;
        let r = self.read_reply(what).await?;
        expect(r, what, ok)
    }

    async fn ehlo(&mut self) -> Result<()> {
        let r = self
            .command(&format!("EHLO {HELO_NAME}"), "EHLO", &[250])
            .await?;
        self.caps = r
            .lines
            .iter()
            .skip(1)
            .map(|l| l.to_ascii_uppercase())
            .collect();
        Ok(())
    }

    fn has(&self, keyword: &str) -> bool {
        self.caps
            .iter()
            .any(|c| c.split_whitespace().next() == Some(keyword))
    }

    fn auth_mechanisms(&self) -> Vec<String> {
        self.caps
            .iter()
            .filter_map(|c| c.strip_prefix("AUTH").map(str::to_owned))
            .flat_map(|rest| {
                rest.trim_start_matches(['=', ' '])
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn expect(r: Reply, what: &str, ok: &[u16]) -> Result<Reply> {
    if ok.contains(&r.code) {
        return Ok(r);
    }
    let kind = match r.code {
        535 | 534 | 530 => ErrorKind::Auth,
        _ => ErrorKind::Server,
    };
    Err(Error::new(
        kind,
        format!("SMTP {what}: the server answered {} {}", r.code, r.text()),
    ))
}

/// Dot-stuff a message and end it with `CRLF.CRLF`. Input lines end in
/// CRLF (canonical form); a bare LF is turned into CRLF.
fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 50 + 5);
    let mut at_line_start = true;
    let mut prev = 0u8;
    for &b in raw {
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        at_line_start = b == b'\n';
        prev = b;
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

/// Deliver `raw` to the submission server. Nothing is sent unless every
/// recipient is accepted.
pub async fn send(
    server: &ServerSettings,
    pin: Option<&str>,
    creds: &Credentials,
    from: &str,
    recipients: &[String],
    raw: &[u8],
) -> Result<()> {
    if server.security == Security::None && !is_local_host(&server.host) {
        return Err(Error::invalid(
            "an unencrypted connection is only allowed to this machine",
        ));
    }
    if recipients.is_empty() {
        return Err(Error::invalid("the message has no recipients"));
    }
    for a in recipients.iter().map(String::as_str).chain([from]) {
        if a.contains(['<', '>', '\r', '\n', ' ']) || !a.contains('@') {
            return Err(Error::invalid(format!("bad address {a}")));
        }
    }
    let tcp = tcp_connect(&server.host, server.port).await?;
    let stream = match server.security {
        Security::Tls => ImapStream::Tls(Box::new(tls::handshake(tcp, &server.host, pin).await?)),
        _ => ImapStream::Plain(tcp),
    };
    let mut c = Conn {
        stream: BufReader::new(stream),
        caps: Vec::new(),
    };
    let greeting = c.read_reply("greeting").await?;
    expect(greeting, "greeting", &[220])?;
    c.ehlo().await?;
    if server.security == Security::Starttls {
        if !c.has("STARTTLS") {
            return Err(Error::new(
                ErrorKind::Tls,
                "SMTP: the server does not offer STARTTLS",
            ));
        }
        c.command("STARTTLS", "STARTTLS", &[220]).await?;
        if !c.stream.buffer().is_empty() {
            return Err(Error::new(
                ErrorKind::Tls,
                "SMTP: data received before the TLS handshake",
            ));
        }
        let ImapStream::Plain(tcp) = c.stream.into_inner() else {
            unreachable!("plain before STARTTLS")
        };
        let tls = tls::handshake(tcp, &server.host, pin).await?;
        c = Conn {
            stream: BufReader::new(ImapStream::Tls(Box::new(tls))),
            caps: Vec::new(),
        };
        c.ehlo().await?;
    }
    authenticate(&mut c, creds).await?;

    let eight_bit = !raw.is_ascii();
    let utf8_addr = !from.is_ascii() || recipients.iter().any(|r| !r.is_ascii());
    let mut mail = format!("MAIL FROM:<{from}>");
    if eight_bit && c.has("8BITMIME") {
        mail.push_str(" BODY=8BITMIME");
    }
    if utf8_addr {
        if !c.has("SMTPUTF8") {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "SMTP: the server cannot take non-ASCII addresses",
            ));
        }
        mail.push_str(" SMTPUTF8");
    }
    if let Some(max) = c.caps.iter().find_map(|l| {
        l.strip_prefix("SIZE ")
            .and_then(|n| n.trim().parse::<u64>().ok())
    }) && max > 0
        && raw.len() as u64 > max
    {
        return Err(Error::new(
            ErrorKind::Server,
            format!("SMTP: the message is larger than the server allows ({max} bytes)"),
        ));
    }
    c.command(&mail, "MAIL FROM", &[250]).await?;
    let mut refused = Vec::new();
    for r in recipients {
        c.send_line(&format!("RCPT TO:<{r}>"), "RCPT TO").await?;
        let reply = c.read_reply("RCPT TO").await?;
        if !matches!(reply.code, 250 | 251) {
            refused.push(format!("{r} ({} {})", reply.code, reply.text()));
        }
    }
    if !refused.is_empty() {
        let _ = c.command("RSET", "RSET", &[250]).await;
        let _ = c.send_line("QUIT", "QUIT").await;
        return Err(Error::new(
            ErrorKind::Server,
            format!("SMTP: not sent, the server refused: {}", refused.join(", ")),
        ));
    }
    c.command("DATA", "DATA", &[354]).await?;
    let body = dot_stuff(raw);
    {
        let w = c.stream.get_mut();
        tokio::time::timeout(COMMAND_TIMEOUT * 4, async {
            w.write_all(&body).await?;
            w.flush().await
        })
        .await
        .map_err(|_| network("DATA", "timed out"))?
        .map_err(|e| network("DATA", e))?;
    }
    let r = c.read_reply("DATA").await?;
    expect(r, "DATA", &[250])?;
    let _ = c.command("QUIT", "QUIT", &[221]).await;
    Ok(())
}

async fn authenticate(c: &mut Conn, creds: &Credentials) -> Result<()> {
    let mechs = c.auth_mechanisms();
    if mechs.is_empty() {
        // A server that offers no AUTH (a local relay) takes mail as is.
        return Ok(());
    }
    let has = |m: &str| mechs.iter().any(|x| x == m);
    match creds {
        Credentials::Password { username, password } => {
            if has("PLAIN") {
                let token = base64(format!("\0{username}\0{password}").as_bytes());
                c.command(&format!("AUTH PLAIN {token}"), "AUTH", &[235])
                    .await?;
            } else if has("LOGIN") {
                c.command("AUTH LOGIN", "AUTH", &[334]).await?;
                c.command(&base64(username.as_bytes()), "AUTH", &[334])
                    .await?;
                c.command(&base64(password.as_bytes()), "AUTH", &[235])
                    .await?;
            } else {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    "SMTP: the server offers no password login (PLAIN or LOGIN)",
                ));
            }
        }
        Credentials::Token {
            username,
            access_token,
        } => {
            if !has("XOAUTH2") {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    "SMTP: the server does not offer XOAUTH2",
                ));
            }
            let token =
                base64(format!("user={username}\x01auth=Bearer {access_token}\x01\x01").as_bytes());
            c.command(&format!("AUTH XOAUTH2 {token}"), "AUTH", &[235])
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"\0u\0p"), "AHUAcA==");
    }

    #[test]
    fn dot_stuffing() {
        assert_eq!(dot_stuff(b"a\r\n.b\r\n"), b"a\r\n..b\r\n.\r\n");
        assert_eq!(dot_stuff(b".x"), b"..x\r\n.\r\n");
        assert_eq!(dot_stuff(b"a\nb"), b"a\r\nb\r\n.\r\n");
    }
}
