// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! IMAP connections: TCP, TLS or STARTTLS, login, and helpers that turn
//! async-imap errors into core errors with a timeout on every command.

pub mod mutf7;
pub mod tls;

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::accounts::{Credentials, Security, ServerSettings};
use crate::{Error, ErrorKind, Result};

/// Time allowed to open a connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Time allowed for one command, including a large FETCH batch.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// A plain or TLS socket.
pub enum ImapStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl std::fmt::Debug for ImapStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ImapStream::Plain(_) => "ImapStream::Plain",
            ImapStream::Tls(_) => "ImapStream::Tls",
        })
    }
}

impl AsyncRead for ImapStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ImapStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            ImapStream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ImapStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            ImapStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            ImapStream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ImapStream::Plain(s) => Pin::new(s).poll_flush(cx),
            ImapStream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            ImapStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            ImapStream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub type Session = async_imap::Session<ImapStream>;
type Client = async_imap::Client<ImapStream>;

/// Map an async-imap error. Server text is kept (it describes the
/// refusal, not mail content); nothing we sent is included.
pub fn imap_error(what: &str, e: async_imap::error::Error) -> Error {
    use async_imap::error::Error as E;
    let kind = match &e {
        E::Io(_) | E::ConnectionLost => ErrorKind::Network,
        E::Bad(_) | E::No(_) | E::Append => ErrorKind::Server,
        E::Parse(_) => ErrorKind::Parse,
        E::Validate(_) => ErrorKind::InvalidInput,
        _ => ErrorKind::Server,
    };
    Error::new(kind, format!("IMAP {what}: {e}"))
}

/// Run one IMAP command with the command timeout.
pub async fn cmd<T, F>(what: &str, fut: F) -> Result<T>
where
    F: Future<Output = async_imap::error::Result<T>>,
{
    match tokio::time::timeout(COMMAND_TIMEOUT, fut).await {
        Ok(r) => r.map_err(|e| imap_error(what, e)),
        Err(_) => Err(Error::new(
            ErrorKind::Network,
            format!("IMAP {what}: timed out"),
        )),
    }
}

async fn tcp_connect(host: &str, port: u16) -> Result<TcpStream> {
    let host = host.trim_matches(['[', ']']);
    match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port))).await {
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
        Ok(Err(e)) => Err(Error::new(
            ErrorKind::Network,
            format!("connect to {host}:{port}: {e}"),
        )),
        Err(_) => Err(Error::new(
            ErrorKind::Network,
            format!("connect to {host}:{port}: timed out"),
        )),
    }
}

async fn greeting(client: &mut Client) -> Result<()> {
    match tokio::time::timeout(COMMAND_TIMEOUT, client.read_response()).await {
        Ok(Ok(Some(_))) => Ok(()),
        Ok(Ok(None)) => Err(Error::new(
            ErrorKind::Network,
            "IMAP: the server closed the connection",
        )),
        Ok(Err(e)) => Err(Error::new(
            ErrorKind::Network,
            format!("IMAP greeting: {e}"),
        )),
        Err(_) => Err(Error::new(ErrorKind::Network, "IMAP greeting: timed out")),
    }
}

/// XOAUTH2 (RFC-less, as Google and Microsoft define it).
struct XOAuth2<'a> {
    user: &'a str,
    token: &'a str,
}

impl async_imap::Authenticator for XOAuth2<'_> {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

/// Open a session: connect, secure the connection as the account says,
/// and log in.
pub async fn connect(
    server: &ServerSettings,
    pin: Option<&str>,
    creds: &Credentials,
) -> Result<Session> {
    if server.security == Security::None && !crate::accounts::is_local_host(&server.host) {
        return Err(Error::invalid(
            "an unencrypted connection is only allowed to this machine",
        ));
    }
    let tcp = tcp_connect(&server.host, server.port).await?;
    let client = match server.security {
        Security::Tls => {
            let tls = tls::handshake(tcp, &server.host, pin).await?;
            let mut c = Client::new(ImapStream::Tls(Box::new(tls)));
            greeting(&mut c).await?;
            c
        }
        Security::None => {
            let mut c = Client::new(ImapStream::Plain(tcp));
            greeting(&mut c).await?;
            c
        }
        Security::Starttls => {
            let mut c = Client::new(ImapStream::Plain(tcp));
            greeting(&mut c).await?;
            cmd("STARTTLS", c.run_command_and_check_ok("STARTTLS", None)).await?;
            let ImapStream::Plain(tcp) = c.into_inner() else {
                unreachable!("plain before STARTTLS")
            };
            let tls = tls::handshake(tcp, &server.host, pin).await?;
            // No new greeting after STARTTLS.
            Client::new(ImapStream::Tls(Box::new(tls)))
        }
    };
    let login = async {
        match creds {
            Credentials::Password { username, password } => {
                client.login(username, password).await.map_err(|(e, _)| e)
            }
            Credentials::Token {
                username,
                access_token,
            } => client
                .authenticate(
                    "XOAUTH2",
                    XOAuth2 {
                        user: username,
                        token: access_token,
                    },
                )
                .await
                .map_err(|(e, _)| e),
        }
    };
    match tokio::time::timeout(COMMAND_TIMEOUT, login).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(async_imap::error::Error::No(_) | async_imap::error::Error::Bad(_))) => Err(
            Error::new(ErrorKind::Auth, "IMAP login: the server refused the login"),
        ),
        Ok(Err(e)) => Err(imap_error("login", e)),
        Err(_) => Err(Error::new(ErrorKind::Network, "IMAP login: timed out")),
    }
}

/// Format UIDs as a compact sequence set: `1:5,7,9:12`.
pub fn uid_set(uids: &[u32]) -> String {
    let mut v = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < v.len() {
        let start = v[i];
        let mut end = start;
        while i + 1 < v.len() && v[i + 1] == end + 1 {
            i += 1;
            end = v[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_sets() {
        assert_eq!(uid_set(&[]), "");
        assert_eq!(uid_set(&[3]), "3");
        assert_eq!(uid_set(&[5, 1, 2, 3, 7, 9, 10, 11, 3]), "1:3,5,7,9:11");
    }
}
