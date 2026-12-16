// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Mail accounts: server settings in the database, the password in the OS
//! keyring.
//!
//! Login is behind [`Credentials`], which already has a token variant for
//! OAuth2 (XOAUTH2 and OAUTHBEARER). OAuth2 itself comes in M7; until then
//! an account with that method is refused.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::secrets::password_key;
use crate::{Core, Error, ErrorKind, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the first byte (IMAP 993, SMTP 465).
    Tls,
    /// Plain connection upgraded with STARTTLS (IMAP 143, SMTP 587).
    Starttls,
    /// No encryption. Allowed only for servers on this machine.
    None,
}

impl Security {
    fn as_str(self) -> &'static str {
        match self {
            Security::Tls => "tls",
            Security::Starttls => "starttls",
            Security::None => "none",
        }
    }

    fn from_db(s: &str) -> Self {
        match s {
            "starttls" => Security::Starttls,
            "none" => Security::None,
            _ => Security::Tls,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum AuthMethod {
    /// Password or app password (PLAIN or LOGIN).
    #[default]
    Password,
    /// OAuth2 (Gmail, Microsoft). Comes in M7.
    Oauth2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ServerSettings {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Account {
    pub id: String,
    pub name: String,
    pub email: String,
    pub imap: Option<ServerSettings>,
    pub smtp: Option<ServerSettings>,
    pub username: String,
    pub auth_method: AuthMethod,
    /// SHA-256 of a trusted self-signed server certificate, hex.
    pub tls_pin: Option<String>,
    /// A password is stored in the keyring.
    pub has_password: bool,
    /// Check for new mail without being asked, while the app is open.
    pub check_automatically: bool,
    /// Minutes between automatic checks.
    pub check_interval_minutes: u32,
    /// Announce new mail (see [`crate::sync::NewMail`]).
    pub notify_new_mail: bool,
    /// When the account was last checked, by hand or automatically.
    pub last_check: Option<i64>,
    /// Folders whose server does not let tags be written: the tags of the
    /// mail there stay on this device.
    pub folders_without_tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Minutes between automatic checks, unless the account says otherwise.
pub const DEFAULT_CHECK_INTERVAL: u32 = 10;
/// The longest time between automatic checks: a day.
pub const MAX_CHECK_INTERVAL: u32 = 1440;

fn yes() -> bool {
    true
}

fn default_check_interval() -> u32 {
    DEFAULT_CHECK_INTERVAL
}

/// Account settings to save. `Debug` leaves out the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountInput {
    /// Missing for a new account.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
    /// Defaults to the address.
    #[serde(default)]
    pub name: String,
    pub email: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub imap: Option<ServerSettings>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub smtp: Option<ServerSettings>,
    /// Defaults to the address.
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub auth_method: AuthMethod,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub tls_pin: Option<String>,
    /// Write-only. Missing keeps the stored password; an empty string
    /// removes it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub password: Option<String>,
    /// Check for new mail without being asked. Default: yes.
    #[serde(default = "yes")]
    pub check_automatically: bool,
    /// Minutes between automatic checks, 1 to 1440. Default: 10.
    #[serde(default = "default_check_interval")]
    pub check_interval_minutes: u32,
    /// Announce new mail. Default: yes.
    #[serde(default = "yes")]
    pub notify_new_mail: bool,
}

impl Default for AccountInput {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            email: String::new(),
            imap: None,
            smtp: None,
            username: String::new(),
            auth_method: AuthMethod::default(),
            tls_pin: None,
            password: None,
            check_automatically: true,
            check_interval_minutes: DEFAULT_CHECK_INTERVAL,
            notify_new_mail: true,
        }
    }
}

impl std::fmt::Debug for AccountInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountInput")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("email", &self.email)
            .field("imap", &self.imap)
            .field("smtp", &self.smtp)
            .field("username", &self.username)
            .field("auth_method", &self.auth_method)
            .field("tls_pin", &self.tls_pin)
            .field("password", &self.password.as_ref().map(|_| "<hidden>"))
            .field("check_automatically", &self.check_automatically)
            .field("check_interval_minutes", &self.check_interval_minutes)
            .field("notify_new_mail", &self.notify_new_mail)
            .finish()
    }
}

/// What removing an account does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountRemoval {
    pub dry_run: bool,
    pub folders: u64,
    /// Messages that were only on this account's server, with a cached
    /// copy here: they go to the trash.
    pub to_trash: u64,
    /// Messages with a kept copy on this device: they stay.
    pub kept: u64,
    /// Queued server changes that are dropped.
    pub pending_ops: u64,
}

/// What a login needs. `Debug` never shows the secret.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    Password {
        username: String,
        password: String,
    },
    /// An OAuth2 access token (XOAUTH2 or OAUTHBEARER). Not produced
    /// before M7.
    Token {
        username: String,
        access_token: String,
    },
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Password { username, .. } => f
                .debug_struct("Password")
                .field("username", username)
                .finish_non_exhaustive(),
            Credentials::Token { username, .. } => f
                .debug_struct("Token")
                .field("username", username)
                .finish_non_exhaustive(),
        }
    }
}

/// Whether a host name is this machine. Unencrypted connections are only
/// allowed there (the test servers).
pub fn is_local_host(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']);
    h.eq_ignore_ascii_case("localhost")
        || h.parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Normalize a certificate pin: 64 hex digits, colons and spaces allowed.
pub fn normalize_pin(pin: &str) -> Result<String> {
    let p: String = pin
        .chars()
        .filter(|c| !matches!(c, ':' | ' '))
        .collect::<String>()
        .to_ascii_lowercase();
    if p.len() != 64 || !p.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::invalid(
            "a certificate pin is a SHA-256 in hex (64 digits)",
        ));
    }
    Ok(p)
}

fn check_server(what: &str, s: &ServerSettings) -> Result<ServerSettings> {
    let host = s.host.trim().to_string();
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('/') {
        return Err(Error::invalid(format!("{what}: bad host name")));
    }
    if s.port == 0 {
        return Err(Error::invalid(format!("{what}: port must be 1–65535")));
    }
    if s.security == Security::None && !is_local_host(&host) {
        return Err(Error::invalid(format!(
            "{what}: an unencrypted connection is only allowed to this machine"
        )));
    }
    Ok(ServerSettings {
        host,
        port: s.port,
        security: s.security,
    })
}

fn row_to_account(r: &rusqlite::Row) -> rusqlite::Result<Account> {
    let server = |h: Option<String>, p: Option<i64>, s: String| {
        h.map(|host| ServerSettings {
            host,
            port: p.unwrap_or(0).clamp(0, 65535) as u16,
            security: Security::from_db(&s),
        })
    };
    Ok(Account {
        id: r.get(0)?,
        name: r.get(1)?,
        email: r.get(2)?,
        imap: server(r.get(3)?, r.get(4)?, r.get(5)?),
        smtp: server(r.get(6)?, r.get(7)?, r.get(8)?),
        username: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
        auth_method: if r.get::<_, String>(10)? == "oauth2" {
            AuthMethod::Oauth2
        } else {
            AuthMethod::Password
        },
        tls_pin: r.get(11)?,
        has_password: false,
        check_automatically: r.get(14)?,
        check_interval_minutes: r.get::<_, i64>(15)?.clamp(1, i64::from(MAX_CHECK_INTERVAL)) as u32,
        notify_new_mail: r.get(16)?,
        last_check: r.get(17)?,
        folders_without_tags: serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default(),
        created_at: r.get(12)?,
        updated_at: r.get(13)?,
    })
}

const ACCOUNT_COLS: &str =
    "id, name, email, imap_host, imap_port, imap_security, smtp_host, smtp_port,
     smtp_security, username, auth_method, tls_pin, created_at, updated_at,
     check_automatically, check_interval_minutes, notify_new_mail, last_check,
     (SELECT json_group_array(path) FROM (SELECT path FROM folders
        WHERE account_id = accounts.id AND takes_keywords = 0 ORDER BY path))";

pub(crate) fn load_account(conn: &Connection, id: &str) -> Result<Account> {
    conn.query_row(
        &format!("SELECT {ACCOUNT_COLS} FROM accounts WHERE id = ?1"),
        [id],
        row_to_account,
    )
    .optional()?
    .ok_or_else(|| Error::not_found(format!("account {id}")))
}

impl Core {
    fn with_secret_flag(&self, mut a: Account) -> Account {
        // A keyring that cannot be reached counts as "no password"; the
        // error shows up when the password is needed.
        a.has_password = matches!(self.secrets().get(&password_key(&a.id)), Ok(Some(_)));
        a
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let list: Vec<Account> = {
            let conn = self.db().conn();
            conn.prepare(&format!(
                "SELECT {ACCOUNT_COLS} FROM accounts ORDER BY ulower(name), id"
            ))?
            .query_map([], row_to_account)?
            .collect::<std::result::Result<_, _>>()?
        };
        Ok(list.into_iter().map(|a| self.with_secret_flag(a)).collect())
    }

    pub fn get_account(&self, id: &str) -> Result<Account> {
        let a = load_account(&self.db().conn(), id)?;
        Ok(self.with_secret_flag(a))
    }

    /// Create or update an account. The password goes to the keyring.
    pub fn save_account(&self, input: &AccountInput) -> Result<Account> {
        let email = input.email.trim().to_string();
        if !email.contains('@') || email.contains(char::is_whitespace) {
            return Err(Error::invalid("the account needs a mail address"));
        }
        if input.auth_method == AuthMethod::Oauth2 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "OAuth2 login (Gmail, Microsoft) is not available yet",
            ));
        }
        let name = match input.name.trim() {
            "" => email.clone(),
            n => n.to_string(),
        };
        let username = match input.username.trim() {
            "" => email.clone(),
            u => u.to_string(),
        };
        let imap = input
            .imap
            .as_ref()
            .map(|s| check_server("IMAP", s))
            .transpose()?;
        let smtp = input
            .smtp
            .as_ref()
            .map(|s| check_server("SMTP", s))
            .transpose()?;
        if !(1..=MAX_CHECK_INTERVAL).contains(&input.check_interval_minutes) {
            return Err(Error::invalid(format!(
                "the time between checks is 1 to {MAX_CHECK_INTERVAL} minutes"
            )));
        }
        let pin = input
            .tls_pin
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(normalize_pin)
            .transpose()?;
        let now = crate::time::now();
        let id = match &input.id {
            Some(id) => {
                load_account(&self.db().conn(), id)?;
                id.clone()
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        // The password first: whoever sees the account change (the watcher
        // of its server) must find the new password, not the old one.
        match input.password.as_deref() {
            Some("") => self.secrets().delete(&password_key(&id))?,
            Some(p) => self.secrets().set(&password_key(&id), p)?,
            None => {}
        }
        {
            let conn = self.db().conn();
            let host = |s: &Option<ServerSettings>| s.as_ref().map(|s| s.host.clone());
            let port = |s: &Option<ServerSettings>| s.as_ref().map(|s| i64::from(s.port));
            let sec = |s: &Option<ServerSettings>| {
                s.as_ref()
                    .map(|s| s.security)
                    .unwrap_or(Security::Tls)
                    .as_str()
            };
            conn.execute(
                "INSERT INTO accounts (id, name, email, imap_host, imap_port, imap_security,
                     smtp_host, smtp_port, smtp_security, username, auth_method, tls_pin,
                     created_at, updated_at, check_automatically, check_interval_minutes,
                     notify_new_mail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'password', ?11, ?12, ?12,
                     ?13, ?14, ?15)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, email = excluded.email,
                     imap_host = excluded.imap_host, imap_port = excluded.imap_port,
                     imap_security = excluded.imap_security, smtp_host = excluded.smtp_host,
                     smtp_port = excluded.smtp_port, smtp_security = excluded.smtp_security,
                     username = excluded.username, auth_method = excluded.auth_method,
                     tls_pin = excluded.tls_pin,
                     -- Never the same twice, so that a change is seen as one.
                     updated_at = max(excluded.updated_at, accounts.updated_at + 1),
                     check_automatically = excluded.check_automatically,
                     check_interval_minutes = excluded.check_interval_minutes,
                     notify_new_mail = excluded.notify_new_mail",
                params![
                    id,
                    name,
                    email,
                    host(&imap),
                    port(&imap),
                    sec(&imap),
                    host(&smtp),
                    port(&smtp),
                    sec(&smtp),
                    username,
                    pin,
                    now,
                    input.check_automatically,
                    input.check_interval_minutes,
                    input.notify_new_mail
                ],
            )?;
        }
        self.get_account(&id)
    }

    /// Remove an account, its folders and its queued server changes. Mail
    /// that was only on its server (cached here) goes to the trash; kept
    /// copies stay. Nothing on the server is touched.
    pub fn delete_account(&self, id: &str, dry_run: bool) -> Result<AccountRemoval> {
        let mut conn = self.db().conn();
        load_account(&conn, id)?;
        let one = |sql: &str| -> Result<u64> {
            Ok(conn.query_row(sql, [id], |r| r.get::<_, i64>(0))? as u64)
        };
        // Messages whose every location is in this account.
        let only_here =
            "SELECT DISTINCT l.message_id FROM locations l JOIN folders f ON f.id = l.folder_id
             WHERE f.account_id = ?1 AND NOT EXISTS (
                 SELECT 1 FROM locations l2 JOIN folders f2 ON f2.id = l2.folder_id
                 WHERE l2.message_id = l.message_id AND f2.account_id != ?1)";
        let report = AccountRemoval {
            dry_run,
            folders: one(
                "SELECT count(*) FROM folders WHERE account_id = ?1 AND role IS NOT 'lalia-settings'",
            )?,
            to_trash: one(&format!(
                "SELECT count(*) FROM messages WHERE kept = 0 AND trashed_at IS NULL AND id IN ({only_here})"
            ))?,
            kept: one(&format!(
                "SELECT count(*) FROM messages WHERE kept = 1 AND id IN ({only_here})"
            ))?,
            pending_ops: one(
                "SELECT count(*) FROM pending_ops WHERE account_id = ?1 AND state IN ('queued', 'running', 'failed')",
            )?,
        };
        if dry_run {
            return Ok(report);
        }
        let tx = conn.transaction()?;
        tx.execute(
            &format!(
                "UPDATE messages SET trashed_at = ?2, trashed_reason = 'account'
                 WHERE kept = 0 AND trashed_at IS NULL AND id IN ({only_here})"
            ),
            params![id, crate::time::now()],
        )?;
        tx.execute("DELETE FROM accounts WHERE id = ?1", [id])?;
        tx.commit()?;
        drop(conn);
        self.secrets().delete(&password_key(id))?;
        Ok(report)
    }

    /// The credentials for logging in to an account's servers.
    pub fn credentials(&self, account: &Account) -> Result<Credentials> {
        match account.auth_method {
            AuthMethod::Password => {
                let password =
                    self.secrets()
                        .get(&password_key(&account.id))?
                        .ok_or_else(|| {
                            Error::new(
                                ErrorKind::Auth,
                                format!("no password stored for account {}", account.name),
                            )
                        })?;
                Ok(Credentials::Password {
                    username: account.username.clone(),
                    password,
                })
            }
            AuthMethod::Oauth2 => Err(Error::new(
                ErrorKind::Unsupported,
                "OAuth2 login is not available yet",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts_and_pins() {
        for h in ["localhost", "127.0.0.1", "127.3.4.5", "::1", "[::1]"] {
            assert!(is_local_host(h), "{h}");
        }
        for h in ["example.org", "10.0.0.1", "localhost.example.org"] {
            assert!(!is_local_host(h), "{h}");
        }
        let pin = "AB:".repeat(31) + "AB";
        assert_eq!(normalize_pin(&pin).unwrap(), "ab".repeat(32));
        assert!(normalize_pin("abc").is_err());
    }

    #[test]
    fn credentials_debug_hides_the_secret() {
        let c = Credentials::Password {
            username: "u".into(),
            password: "hunter2".into(),
        };
        assert!(!format!("{c:?}").contains("hunter2"));
        let i = AccountInput {
            password: Some("hunter2".into()),
            ..Default::default()
        };
        assert!(!format!("{i:?}").contains("hunter2"));
    }
}
