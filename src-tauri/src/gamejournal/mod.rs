//! Game Journal, the optional web journal Guild logs in to (`.superpowers/2026-11-30-gamejournal-sync.md`).
//!
//! `Session` owns the whole lifecycle: the server setting, the keyring credential, the profile cache, the Settings dot
//! and the one log-in attempt. Changes that must not interleave (a server change, starting an attempt, storing or
//! forgetting the credential) take `life`; responses only apply to the session (`Life::session`) that sent them.

pub mod auth;
pub mod client;
#[cfg(test)]
mod testing;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::cache::db;
use crate::msg::Msg;
use crate::settings;
use client::{ApiError, Client, Me, Token};

/// A session token and the server origin that issued it; the token is only ever sent there.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub origin: String,
    pub token: Token,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// The keyring value.
#[derive(Serialize, Deserialize)]
struct Stored {
    origin: String,
    token: String,
}

impl Credential {
    fn to_json(&self) -> String {
        serde_json::to_string(&Stored {
            origin: self.origin.clone(),
            token: self.token.expose().to_string(),
        })
        .expect("a credential serializes")
    }

    /// `None` when unreadable or when this build refuses its origin (`client::server_origin`).
    fn from_json(json: &str) -> Option<Self> {
        let stored: Stored = serde_json::from_str(json).ok()?;
        let origin = client::server_origin(&stored.origin).ok()?;
        (origin == stored.origin && !stored.token.is_empty()).then(|| Self {
            origin,
            token: Token::new(stored.token),
        })
    }
}

/// Where the credential is kept: the OS keyring, or a fake in tests. `load` fails when the store can't be read,
/// which is not the same as holding nothing.
pub trait CredentialStore: Send + Sync + 'static {
    fn load(&self) -> Result<Option<String>, Msg>;
    fn save(&self, value: Option<&str>) -> Result<(), Msg>;
}

pub struct Keyring;

impl CredentialStore for Keyring {
    fn load(&self) -> Result<Option<String>, Msg> {
        settings::gamejournal_credential()
    }

    fn save(&self, value: Option<&str>) -> Result<(), Msg> {
        settings::set_gamejournal_credential(value)
    }
}

/// What the owner types at the server's `/device` page.
#[derive(Serialize, Clone, Debug, PartialEq, Eq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SignInCode {
    /// `ABCD-EFGH`.
    pub user_code: String,
    /// The page as the owner reads it, like `journal.biem.cloud/device`.
    pub page: String,
}

struct Attempt {
    id: u64,
    origin: String,
    user_code: Option<String>,
}

#[derive(Default)]
struct Life {
    attempt: Option<Attempt>,
    next: u64,
    /// Raised whenever the credential is stored or forgotten.
    session: u64,
}

pub struct Session<S> {
    store: S,
    db: PathBuf,
    avatars: PathBuf,
    life: Mutex<Life>,
    /// The running attempt's id (0 for none), readable without `life`, which may be held across keyring calls.
    active: AtomicU64,
    stop: tokio::sync::Notify,
    /// One profile refresh at a time; a refresh asked for meanwhile waits for it instead of starting another.
    refreshing: tokio::sync::Mutex<()>,
    attention: AtomicBool,
}

impl<S: CredentialStore> Session<S> {
    /// `avatars` is a cache folder.
    pub fn new(store: S, db: PathBuf, avatars: PathBuf) -> Self {
        Self {
            store,
            db,
            avatars,
            life: Mutex::default(),
            active: AtomicU64::new(0),
            stop: tokio::sync::Notify::new(),
            refreshing: tokio::sync::Mutex::new(()),
            attention: AtomicBool::new(false),
        }
    }

    fn life(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn conn(&self) -> Result<Connection, Msg> {
        db::open(&self.db).map_err(Msg::from)
    }

    /// The stored credential; an unreadable one counts as none.
    pub fn credential(&self) -> Result<Option<Credential>, Msg> {
        Ok(self.store.load()?.and_then(|json| {
            let credential = Credential::from_json(&json);
            if credential.is_none() {
                tracing::warn!("the stored Game Journal log-in is unreadable; ignored");
            }
            credential
        }))
    }

    /// The session counter and the credential, read together.
    fn snapshot(&self) -> (u64, Result<Option<Credential>, Msg>) {
        let life = self.life();
        (life.session, self.credential())
    }

    /// The Settings dot: Game Journal ended the session, until a log-in or Dismiss.
    pub fn attention(&self) -> bool {
        self.attention.load(Ordering::SeqCst)
    }

    pub fn load_attention(&self, conn: &Connection) {
        let on = db::setting(conn, settings::GAMEJOURNAL_SIGNED_OUT)
            .ok()
            .flatten()
            .is_some();
        self.attention.store(on, Ordering::SeqCst);
    }

    pub fn set_attention(&self, on: bool) {
        self.attention.store(on, Ordering::SeqCst);
        let saved = self.conn().and_then(|conn| {
            db::set_setting(
                &conn,
                settings::GAMEJOURNAL_SIGNED_OUT,
                on.then_some("true"),
            )
            .map_err(Msg::from)
        });
        if let Err(e) = saved {
            tracing::warn!("saving the Game Journal dot: {e}");
        }
    }

    /// Changes the server address, never while logged in or during a log-in.
    pub fn set_server(&self, value: Option<&str>) -> Result<(), Msg> {
        let life = self.life();
        if life.attempt.is_some() {
            return Err(msg!(gameJournalLoggingIn));
        }
        if self.credential()?.is_some() {
            return Err(msg!(gameJournalLogOutFirst));
        }
        settings::update(&self.conn()?, settings::GAMEJOURNAL_SERVER, value)?;
        drop(life);
        Ok(())
    }

    /// Starts an attempt against the server as set now, ending any other; returns its id and the origin.
    fn begin(&self) -> Result<(u64, String), Msg> {
        let mut life = self.life();
        let origin = settings::gamejournal_server(&self.conn()?)?;
        life.next += 1;
        let id = life.next;
        life.attempt = Some(Attempt {
            id,
            origin: origin.clone(),
            user_code: None,
        });
        self.active.store(id, Ordering::SeqCst);
        self.stop.notify_waiters();
        Ok((id, origin))
    }

    fn active(&self, id: u64) -> bool {
        self.active.load(Ordering::SeqCst) == id
    }

    /// Ends the attempt `id` if it is still the running one.
    fn end(&self, id: u64) {
        let mut life = self.life();
        if life.attempt.as_ref().is_some_and(|a| a.id == id) {
            life.attempt = None;
            self.active.store(0, Ordering::SeqCst);
        }
    }

    /// Stops the running attempt, if any: Cancel, Settings closing, the window hiding, the app exiting.
    pub fn cancel(&self) {
        let mut life = self.life();
        life.attempt = None;
        self.active.store(0, Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    /// The approval page of the running attempt, once it has a code.
    pub fn page(&self) -> Option<String> {
        let life = self.life();
        let attempt = life.attempt.as_ref()?;
        let client = Client::new(&attempt.origin, None).ok()?;
        Some(client.device_page(attempt.user_code.as_deref()?))
    }

    /// Stores the credential if attempt `id` is still running; false when it was stopped. One step under `life`,
    /// so a cancel either comes first and nothing is stored, or after and the log-in stands.
    fn commit(&self, id: u64, credential: &Credential) -> Result<bool, Msg> {
        let mut life = self.life();
        if !life.attempt.as_ref().is_some_and(|a| a.id == id) {
            return Ok(false);
        }
        life.attempt = None;
        self.active.store(0, Ordering::SeqCst);
        self.store.save(Some(&credential.to_json()))?;
        life.session += 1;
        drop(life);
        self.set_attention(false);
        Ok(true)
    }

    /// Forgets the credential (first, whatever SQLite does), then the profile and avatar; with `only` set, only if
    /// that session is still the current one. True when it forgot.
    fn forget(&self, only: Option<u64>) -> Result<bool, Msg> {
        let mut life = self.life();
        if only.is_some_and(|s| s != life.session) {
            return Ok(false);
        }
        self.store.save(None)?;
        life.session += 1;
        drop(life);
        if let Err(e) = self.conn().and_then(|conn| set_profile(&conn, None)) {
            tracing::warn!("forgetting the Game Journal profile: {e}");
        }
        self.remove_avatars(None);
        Ok(true)
    }

    /// Game Journal answered 401 for `session`: forget it and raise the dot, unless a newer session replaced it.
    fn lose(&self, session: u64) -> bool {
        match self.forget(Some(session)) {
            Ok(true) => {
                tracing::info!("Game Journal ended the session; logged out");
                self.set_attention(true);
                true
            }
            Ok(false) => false,
            Err(e) => {
                tracing::warn!("forgetting the Game Journal log-in: {e}");
                false
            }
        }
    }

    pub fn profile(&self) -> Option<Me> {
        profile(&self.conn().ok()?)
    }

    /// The cached avatar for `url`, named by the URL, so a new URL never shows the old picture.
    pub fn avatar_file(&self, url: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let hash = crate::tools::hex(&Sha256::digest(url.as_bytes()));
        self.avatars
            .join(format!("gamejournal-avatar-{}.jpg", &hash[..16]))
    }

    /// Removes every cached avatar but `keep`.
    fn remove_avatars(&self, keep: Option<&Path>) {
        for entry in fs_err::read_dir(&self.avatars)
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let ours = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("gamejournal-avatar"));
            if ours && Some(path.as_path()) != keep {
                _ = fs_err::remove_file(&path);
            }
        }
    }

    /// Stores what `GET /me` answered for `session`, unless that session has ended since.
    fn save_profile(&self, session: u64, me: &Me, avatar: Option<Vec<u8>>) {
        let life = self.life();
        if life.session != session {
            return;
        }
        let file = me.avatar_url.as_deref().map(|url| self.avatar_file(url));
        if let (Some(file), Some(bytes)) = (&file, avatar) {
            save_avatar(&bytes, file);
        }
        self.remove_avatars(file.as_deref());
        if let Err(e) = self.conn().and_then(|conn| set_profile(&conn, Some(me))) {
            tracing::warn!("saving the Game Journal profile: {e}");
        }
    }
}

impl<S: CredentialStore> Session<S> {
    async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> T {
        let this = Arc::clone(self);
        tauri::async_runtime::spawn_blocking(move || f(&this))
            .await
            .expect("Game Journal work panicked")
    }

    /// Sleeps `pause` unless attempt `id` is stopped first; true when it should keep going.
    async fn wait(&self, id: u64, pause: Duration) -> bool {
        if !self.active(id) {
            return false;
        }
        let stopped = tokio::time::timeout(pause, self.stop.notified())
            .await
            .is_ok();
        !stopped && self.active(id)
    }

    /// Logs in with the device flow: hands the code to `on_code`, opens the approval page with `open`, polls until
    /// the owner approves or denies, the code expires, or the attempt is stopped, then stores the credential.
    pub async fn log_in(
        self: &Arc<Self>,
        on_code: impl FnOnce(SignInCode),
        open: impl Fn(&str),
    ) -> Result<(), Msg> {
        let (id, origin) = self.run(Self::begin).await?;
        let result = self.attempt(id, &origin, on_code, open).await;
        self.end(id);
        result?;
        self.refresh().await;
        Ok(())
    }

    async fn attempt(
        self: &Arc<Self>,
        id: u64,
        origin: &str,
        on_code: impl FnOnce(SignInCode),
        open: impl Fn(&str),
    ) -> Result<(), Msg> {
        let client = Client::new(origin, None)?;
        let code = client.device_code().await?;
        let started = tokio::time::Instant::now();
        {
            let mut life = self.life();
            match life.attempt.as_mut() {
                Some(attempt) if attempt.id == id => {
                    attempt.user_code = Some(code.user_code.clone())
                }
                _ => return Err(msg!(gameJournalLogInStopped)),
            }
        }
        on_code(SignInCode {
            user_code: auth::format_user_code(&code.user_code),
            page: client.device_page_label(),
        });
        open(&client.device_page(&code.user_code));
        let device = code.device_code.as_str();
        let token = auth::poll_until_done(
            code.interval,
            code.expires_in,
            || started.elapsed(),
            || client.device_token(device),
            |pause| self.wait(id, pause),
        )
        .await?;
        let credential = Credential {
            origin: origin.to_string(),
            token,
        };
        let committed = self
            .run({
                let credential = credential.clone();
                move |s| s.commit(id, &credential)
            })
            .await;
        if !matches!(committed, Ok(true)) {
            // Stopped while the server was answering, or the keyring refused it: end that session again.
            revoke(&credential).await;
        }
        match committed {
            Ok(true) => Ok(()),
            Ok(false) => Err(msg!(gameJournalLogInStopped)),
            Err(e) => Err(e),
        }
    }

    /// Reads the profile from `GET /api/v1/me` and stores it with its avatar; a 401 logs out and raises the dot.
    /// Fails quietly otherwise. Applies only to the session that asked.
    pub async fn refresh(self: &Arc<Self>) {
        let Ok(_turn) = self.refreshing.try_lock() else {
            drop(self.refreshing.lock().await);
            return;
        };
        let (session, credential) = self.run(Self::snapshot).await;
        let credential = match credential {
            Ok(Some(c)) => c,
            Ok(None) => return,
            Err(e) => return tracing::warn!("reading the Game Journal log-in: {e}"),
        };
        let client = match Client::new(&credential.origin, Some(credential.token)) {
            Ok(client) => client,
            Err(e) => return tracing::warn!("Game Journal client: {e}"),
        };
        match client.me().await {
            Ok(me) => {
                let bytes = match &me.avatar_url {
                    Some(url) if !self.avatar_file(url).exists() => client.avatar(url).await,
                    _ => None,
                };
                self.run(move |s| s.save_profile(session, &me, bytes)).await;
            }
            Err(ApiError::Unauthorized) => {
                self.run(move |s| s.lose(session)).await;
            }
            Err(e) => tracing::warn!("Game Journal profile: {e:?}"),
        }
    }

    /// Ends the session on the server (best effort), then forgets it here, whatever the server said.
    pub async fn log_out(self: &Arc<Self>) -> Result<(), Msg> {
        let (session, credential) = self.run(Self::snapshot).await;
        if let Some(credential) = credential? {
            revoke(&credential).await;
        }
        self.run(move |s| {
            s.forget(Some(session))?;
            s.set_attention(false);
            Ok(())
        })
        .await
    }
}

/// `DELETE /api/v1/session` with `credential`, best effort.
async fn revoke(credential: &Credential) {
    let ended = match Client::new(&credential.origin, Some(credential.token.clone())) {
        Ok(client) => client.sign_out().await.map_err(|e| format!("{e:?}")),
        Err(e) => Err(e.to_string()),
    };
    if let Err(e) = ended {
        tracing::warn!("ending the Game Journal session: {e}");
    }
}

pub fn profile(conn: &Connection) -> Option<Me> {
    let json = db::setting(conn, settings::GAMEJOURNAL_PROFILE).ok()??;
    serde_json::from_str(&json).ok()
}

pub fn set_profile(conn: &Connection, me: Option<&Me>) -> Result<(), Msg> {
    let json = me.map(|m| serde_json::to_string(m).expect("a profile serializes"));
    db::set_setting(conn, settings::GAMEJOURNAL_PROFILE, json.as_deref()).map_err(Msg::from)
}

/// Stores an avatar as a 96 px JPEG; false when it isn't a PNG or JPEG, is over 4096 px a side, or can't be written.
pub fn save_avatar(bytes: &[u8], dest: &Path) -> bool {
    let saved = || -> image::ImageResult<bool> {
        let mut reader =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
        if !matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
        ) {
            return Ok(false);
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(128 << 20);
        reader.limits(limits);
        let small = image::DynamicImage::ImageRgb8(reader.decode()?.thumbnail(96, 96).to_rgb8());
        let tmp = dest.with_extension("tmp");
        fs_err::create_dir_all(dest.parent().unwrap_or(Path::new(".")))?;
        small.save_with_format(&tmp, image::ImageFormat::Jpeg)?;
        fs_err::rename(&tmp, dest)?;
        Ok(true)
    };
    saved().unwrap_or_else(|e| {
        tracing::warn!("Game Journal avatar: {e}");
        false
    })
}

#[cfg(test)]
mod tests;
