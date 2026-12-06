//! Users (persisted) and web sessions (in memory).
//!
//! Users live in `<data>/users.json`, rewritten atomically (temp file + rename) on
//! every change. Each user stores `salt` and `key = Argon2id(password, salt)` (see
//! `nmp_core::auth`): the same key checks web logins and authenticates the audio
//! handshake. Passwords are never stored.
//!
//! Web sessions are random 256-bit tokens kept in memory (a restart logs everybody
//! out, which is acceptable for a rehearsal tool). The current user and their admin
//! flag are re-read from the store on every request, so deleting or demoting a user
//! takes effect immediately.

use anyhow::{bail, Context, Result};
use nmp_core::auth::{self, Key, KEY_LEN, SALT_LEN};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MIN_PASSWORD_LEN: usize = 10;
/// Web sessions expire after a day: an exposed panel should not keep stolen cookies
/// valid for long.
const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);
const SESSION_TOKEN_LEN: usize = 32;

/// Audio-handshake credentials of every user: what the engine needs, nothing more.
pub type AudioKeys = HashMap<String, ([u8; SALT_LEN], Key)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredUser {
    username: String,
    admin: bool,
    salt: String,
    key: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsersFile {
    users: Vec<StoredUser>,
}

/// Public view of a user (JSON for the admin page).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UserInfo {
    pub username: String,
    pub admin: bool,
}

#[derive(Debug)]
pub struct UserStore {
    path: PathBuf,
    users: Vec<StoredUser>,
}

/// Writes a file readable by the server's user only (users, secrets).
fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    std::fs::write(path, contents).with_context(|| format!("cannot write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Random server secret in `<dir>/secret.key`, created on first start. Keys the
/// stateless UDP handshake cookies and the decoy salts of unknown users, so it must
/// be stable across restarts (else comparing salts before/after reveals real users).
pub fn server_secret(dir: &Path) -> Result<Key> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("secret.key");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            unhex::<KEY_LEN>(text.trim()).with_context(|| format!("invalid {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let secret = random_bytes::<KEY_LEN>();
            write_private(&path, hex(&secret).as_bytes())?;
            Ok(secret)
        }
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

const INITIAL_PASSWORD_FILE: &str = "initial-admin-password.txt";

/// Stores the generated first admin password for installers and background services.
pub fn write_initial_password(dir: &Path, password: &str) -> Result<()> {
    write_private(&dir.join(INITIAL_PASSWORD_FILE), password.as_bytes())
}

/// Fresh random bytes from the OS.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS random source available");
    b
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// User names: 1-32 chars of letters, digits, `.`, `_`, `-` (they are shown in the
/// mixer and travel in the UDP Hello, which is limited to 32 bytes).
pub fn validate_username(name: &str) -> Result<()> {
    let ok_len = !name.is_empty() && name.len() <= nmp_core::protocol::MAX_NAME_LEN;
    let ok_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok_len || !ok_chars {
        bail!("user name must be 1-32 characters: letters, digits, '.', '_' or '-'");
    }
    Ok(())
}

pub fn validate_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        bail!("password must have at least {MIN_PASSWORD_LEN} characters");
    }
    Ok(())
}

impl UserStore {
    /// Loads `<dir>/users.json`. When there is no user yet, creates an `admin` account
    /// with `initial_admin_password`, or a random one that is returned so it can be
    /// shown once in the logs.
    pub fn open(
        dir: &Path,
        initial_admin_password: Option<&str>,
    ) -> Result<(Self, Option<String>)> {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join("users.json");
        let users = match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str::<UsersFile>(&text)
                    .with_context(|| format!("invalid {}", path.display()))?
                    .users
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let mut store = Self { path, users };
        let mut generated = None;
        if store.users.is_empty() {
            let password = match initial_admin_password {
                Some(p) => p.to_owned(),
                None => {
                    let p = hex(&random_bytes::<8>());
                    generated = Some(p.clone());
                    p
                }
            };
            store.create("admin", &password, true)?;
        }
        Ok((store, generated))
    }

    pub fn list(&self) -> Vec<UserInfo> {
        let mut v: Vec<_> = self
            .users
            .iter()
            .map(|u| UserInfo {
                username: u.username.clone(),
                admin: u.admin,
            })
            .collect();
        v.sort_by(|a, b| a.username.cmp(&b.username));
        v
    }

    pub fn get(&self, username: &str) -> Option<UserInfo> {
        self.users
            .iter()
            .find(|u| u.username == username)
            .map(|u| UserInfo {
                username: u.username.clone(),
                admin: u.admin,
            })
    }

    /// Checks a password (Argon2: ~20-50 ms, call from a blocking context).
    pub fn verify(&self, username: &str, password: &str) -> Option<UserInfo> {
        let Some(u) = self.users.iter().find(|u| u.username == username) else {
            // Same cost as a real check, so response time does not reveal user names.
            let _ = auth::derive_key(password, &[0u8; SALT_LEN]);
            return None;
        };
        let salt = unhex::<SALT_LEN>(&u.salt)?;
        let stored = unhex::<KEY_LEN>(&u.key)?;
        auth::keys_equal(&auth::derive_key(password, &salt), &stored).then(|| UserInfo {
            username: u.username.clone(),
            admin: u.admin,
        })
    }

    pub fn create(&mut self, username: &str, password: &str, admin: bool) -> Result<()> {
        validate_username(username)?;
        validate_password(password)?;
        if self.users.iter().any(|u| u.username == username) {
            bail!("user '{username}' already exists");
        }
        let (salt, key) = new_credentials(password);
        self.users.push(StoredUser {
            username: username.to_owned(),
            admin,
            salt,
            key,
        });
        self.save()
    }

    /// Changes the password and/or admin flag. Refuses to remove the last admin.
    pub fn update(
        &mut self,
        username: &str,
        password: Option<&str>,
        admin: Option<bool>,
    ) -> Result<()> {
        if let Some(p) = password {
            validate_password(p)?;
        }
        if admin == Some(false) && self.is_last_admin(username) {
            bail!("cannot remove the admin role from the last admin");
        }
        let u = self
            .users
            .iter_mut()
            .find(|u| u.username == username)
            .with_context(|| format!("no user '{username}'"))?;
        if let Some(p) = password {
            (u.salt, u.key) = new_credentials(p);
            if u.admin {
                // The generated password is no longer the admin's: do not leave it around.
                if let Some(dir) = self.path.parent() {
                    let _ = std::fs::remove_file(dir.join(INITIAL_PASSWORD_FILE));
                }
            }
        }
        if let Some(a) = admin {
            u.admin = a;
        }
        self.save()
    }

    pub fn delete(&mut self, username: &str) -> Result<()> {
        if self.is_last_admin(username) {
            bail!("cannot delete the last admin");
        }
        let before = self.users.len();
        self.users.retain(|u| u.username != username);
        if self.users.len() == before {
            bail!("no user '{username}'");
        }
        self.save()
    }

    /// Credentials for the audio engine.
    pub fn audio_keys(&self) -> Arc<AudioKeys> {
        Arc::new(
            self.users
                .iter()
                .filter_map(|u| Some((u.username.clone(), (unhex(&u.salt)?, unhex(&u.key)?))))
                .collect(),
        )
    }

    fn is_last_admin(&self, username: &str) -> bool {
        let admins: Vec<_> = self.users.iter().filter(|u| u.admin).collect();
        admins.len() == 1 && admins[0].username == username
    }

    fn save(&self) -> Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&UsersFile {
            users: self.users.clone(),
        })?;
        write_private(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("cannot replace {}", self.path.display()))
    }
}

fn new_credentials(password: &str) -> (String, String) {
    let salt = random_bytes::<SALT_LEN>();
    (hex(&salt), hex(&auth::derive_key(password, &salt)))
}

/// In-memory web sessions: token -> (user name, expiry).
#[derive(Debug, Default)]
pub struct WebSessions {
    sessions: HashMap<String, (String, Instant)>,
}

impl WebSessions {
    pub fn create(&mut self, username: &str) -> String {
        let now = Instant::now();
        self.sessions.retain(|_, (_, exp)| *exp > now);
        let token = hex(&random_bytes::<SESSION_TOKEN_LEN>());
        self.sessions
            .insert(token.clone(), (username.to_owned(), now + SESSION_TTL));
        token
    }

    pub fn user(&self, token: &str) -> Option<&str> {
        self.sessions
            .get(token)
            .filter(|(_, exp)| *exp > Instant::now())
            .map(|(u, _)| u.as_str())
    }

    pub fn remove(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    pub fn remove_user(&mut self, username: &str) {
        self.sessions.retain(|_, (u, _)| u != username);
    }

    pub const fn ttl() -> Duration {
        SESSION_TTL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nmp-users-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn bootstrap_persist_and_protect_last_admin() {
        let dir = temp_dir("a");
        let (mut s, generated) = UserStore::open(&dir, None).unwrap();
        let pw = generated.expect("random admin password on first start");
        assert!(s.verify("admin", &pw).is_some_and(|u| u.admin));
        assert!(s.verify("admin", "wrong-password").is_none());

        s.create("alice", "alice-password", false).unwrap();
        assert!(
            s.create("alice", "another-pass", false).is_err(),
            "duplicate"
        );
        assert!(s.create("bad name", "alice-password", false).is_err());
        assert!(s.create("bob", "short", false).is_err());
        assert!(s.delete("admin").is_err(), "last admin");
        assert!(s.update("admin", None, Some(false)).is_err(), "last admin");

        // Reload from disk: same users, no new bootstrap.
        let (s2, generated) = UserStore::open(&dir, None).unwrap();
        assert!(generated.is_none());
        assert_eq!(s2.list().len(), 2);
        assert!(s2.verify("alice", "alice-password").is_some());
        assert_eq!(s2.audio_keys().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sessions_expire_with_user_removal() {
        let mut w = WebSessions::default();
        let t = w.create("alice");
        assert_eq!(w.user(&t), Some("alice"));
        w.remove_user("alice");
        assert_eq!(w.user(&t), None);
    }
}
