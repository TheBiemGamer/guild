//! Game Journal, the optional web journal Guild logs in to (`.superpowers/2026-11-30-gamejournal-sync.md`).
//!
//! `Session` owns the whole lifecycle: the server setting, the keyring credential, the profile cache, the Settings dot
//! and the one log-in attempt. Whatever touches the credential runs under `life` and bumps its generation, and every
//! later effect (a profile, a 401, a cleanup) only applies to the generation that started it. Attempts are stopped
//! without `life`, which a keyring unlock prompt can hold for a while.

pub mod artwork;
pub mod auth;
pub mod client;
pub mod statuses;
#[cfg(test)]
mod testing;
pub mod writing;

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::cache::db;
use crate::msg::Msg;
use client::{ApiError, Client, DEFAULT_SERVER, Me, Poll, Token};

/// Debug and test builds keep their own Game Journal state, as they keep their own keyring entry
/// (`settings::gamejournal_credential`), so one build never shows another build's account.
const NS: &str = if cfg!(test) {
    "_test"
} else if cfg!(debug_assertions) {
    "_debug"
} else {
    ""
};

fn key(base: &str) -> String {
    format!("{base}{NS}")
}

/// Settings rows: the server address (an origin; none is the default), the profile from `GET /me` bound to the
/// credential it was read with, and the dot after a 401.
fn server_key() -> String {
    key("gamejournal_server")
}
fn profile_key() -> String {
    key("gamejournal_profile")
}
fn dot_key() -> String {
    key("gamejournal_signed_out")
}

/// The server address set here; one this build refuses (another build's `http://localhost`) reads as the default.
pub fn server(conn: &Connection) -> Result<String, Msg> {
    Ok(db::setting(conn, &server_key())?
        .and_then(|v| client::server_origin(&v).ok())
        .unwrap_or_else(|| DEFAULT_SERVER.into()))
}

/// A session token, the server origin that issued it (the token is only ever sent there), and a non-secret id that
/// ties the cached profile to this credential.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub origin: String,
    pub token: Token,
    pub id: String,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("origin", &self.origin)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    origin: String,
    token: String,
    id: String,
}

impl Credential {
    fn new(origin: &str, token: Token) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self {
            origin: origin.into(),
            token,
            id: format!(
                "{nanos:x}-{:x}-{:x}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::SeqCst)
            ),
        }
    }

    fn to_json(&self) -> String {
        serde_json::to_string(&Stored {
            origin: self.origin.clone(),
            token: self.token.expose().to_string(),
            id: self.id.clone(),
        })
        .expect("a credential serializes")
    }

    /// `None` when unreadable or when this build refuses its origin (`client::server_origin`).
    fn from_json(json: &str) -> Option<Self> {
        let stored: Stored = serde_json::from_str(json).ok()?;
        let origin = client::server_origin(&stored.origin).ok()?;
        (origin == stored.origin && !stored.token.is_empty() && !stored.id.is_empty()).then(|| {
            Self {
                origin,
                token: Token::new(stored.token),
                id: stored.id,
            }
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
        crate::settings::gamejournal_credential()
    }

    fn save(&self, value: Option<&str>) -> Result<(), Msg> {
        crate::settings::set_gamejournal_credential(value)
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

/// The profile row: `GET /me`'s answer for the credential with `credential` as its id.
#[derive(Serialize, Deserialize)]
struct Profile {
    credential: String,
    me: Me,
}

pub struct Session<S> {
    store: S,
    db: PathBuf,
    avatars: PathBuf,
    /// The credential's generation, raised whenever it is stored or forgotten; held across keyring calls.
    life: Mutex<u64>,
    /// `life`'s value, readable without waiting for it.
    generation: AtomicU64,
    /// Attempt ids handed out; ids below `floor` were stopped before or while starting.
    next: AtomicU64,
    floor: AtomicU64,
    /// The running attempt, 0 for none.
    active: AtomicU64,
    /// The running attempt's approval page, by attempt.
    page: Mutex<Option<(u64, String)>>,
    stop: tokio::sync::Notify,
    /// The generation the last profile refresh ran for; a refresh asked for meanwhile reuses its answer.
    refreshing: tokio::sync::Mutex<Option<u64>>,
    attention: AtomicBool,
    /// A 401 for this generation whose keyring deletion failed; retried on the next refresh or Log out.
    latched: Mutex<Option<(u64, Msg)>>,
    /// Work that may still end a session on the server (`Hold`), for a bounded wait at exit.
    late: AtomicUsize,
    drained: tokio::sync::Notify,
    statuses: statuses::Memory,
    writing: writing::Memory,
    artwork: artwork::Memory,
}

impl<S: CredentialStore> Session<S> {
    /// `art` is the cache folder; avatars go in a folder of their own under it.
    pub fn new(store: S, db: PathBuf, art: &Path) -> Self {
        Self {
            store,
            db,
            avatars: art.join(key("gamejournal")),
            life: Mutex::new(0),
            generation: AtomicU64::new(0),
            next: AtomicU64::new(0),
            floor: AtomicU64::new(0),
            active: AtomicU64::new(0),
            page: Mutex::new(None),
            stop: tokio::sync::Notify::new(),
            refreshing: tokio::sync::Mutex::new(None),
            attention: AtomicBool::new(false),
            latched: Mutex::new(None),
            late: AtomicUsize::new(0),
            drained: tokio::sync::Notify::new(),
            statuses: statuses::Memory::default(),
            writing: writing::Memory::default(),
            artwork: artwork::Memory::default(),
        }
    }

    fn life(&self) -> MutexGuard<'_, u64> {
        self.life.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Call with `life` held.
    fn bump(&self, life: &mut u64) {
        *life += 1;
        self.generation.store(*life, Ordering::SeqCst);
        self.statuses.ended();
    }

    fn conn(&self) -> Result<Connection, Msg> {
        db::open(&self.db).map_err(Msg::from)
    }

    /// The stored credential; an unreadable one counts as none, a keyring that can't be read is an error.
    pub fn credential(&self) -> Result<Option<Credential>, Msg> {
        Ok(self.store.load()?.and_then(|json| {
            let credential = Credential::from_json(&json);
            if credential.is_none() {
                tracing::warn!("the stored Game Journal log-in is unreadable; ignored");
            }
            credential
        }))
    }

    fn snapshot(&self) -> (u64, Result<Option<Credential>, Msg>) {
        let life = self.life();
        (*life, self.credential())
    }

    /// A 401 the keyring didn't let Guild act on, for the current generation.
    pub fn latched(&self) -> Option<Msg> {
        let latched = self.latched.lock().unwrap_or_else(|e| e.into_inner());
        latched
            .as_ref()
            .filter(|(g, _)| *g == self.generation.load(Ordering::SeqCst))
            .map(|(_, e)| e.clone())
    }

    /// The Settings dot: Game Journal ended the session, until a log-in or Dismiss.
    pub fn attention(&self) -> bool {
        self.attention.load(Ordering::SeqCst)
    }

    pub fn load_attention(&self, conn: &Connection) {
        let on = db::setting(conn, &dot_key()).ok().flatten().is_some();
        self.attention.store(on, Ordering::SeqCst);
    }

    /// Call with `life` held.
    fn set_dot(&self, on: bool) {
        self.attention.store(on, Ordering::SeqCst);
        let saved = self.conn().and_then(|conn| {
            db::set_setting(&conn, &dot_key(), on.then_some("true")).map_err(Msg::from)
        });
        if let Err(e) = saved {
            tracing::warn!("saving the Game Journal dot: {e}");
        }
    }

    pub fn dismiss(&self) {
        let _life = self.life();
        self.set_dot(false);
    }

    pub fn server(&self) -> Result<String, Msg> {
        server(&self.conn()?)
    }

    /// An id for a log-in attempt; reserved before the attempt starts, so it can be stopped before it does.
    pub fn reserve(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn alive(&self, id: u64) -> bool {
        self.active.load(Ordering::SeqCst) == id
    }

    /// Stops attempt `id`, running or still queued, and nothing newer. Never waits for `life`.
    pub fn cancel(&self, id: u64) {
        // The floor first: an attempt starting meanwhile reads it after claiming `active`, and backs out.
        self.floor.fetch_max(id + 1, Ordering::SeqCst);
        _ = self
            .active
            .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    /// Stops every attempt reserved so far: the window hid, or the app is quitting. Never waits for `life`.
    pub fn stop_all(&self) {
        self.floor
            .fetch_max(self.next.load(Ordering::SeqCst) + 1, Ordering::SeqCst);
        self.active.store(0, Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    /// Starts attempt `id` against `server` (the address the owner sees; `None` for the default), saving it as the
    /// server setting. Refuses while logged in, and when `id` was stopped or a newer attempt runs.
    fn begin(&self, id: u64, server: Option<&str>) -> Result<String, Msg> {
        let _life = self.life();
        let stopped = || msg!(gameJournalLogInStopped);
        if id < self.floor.load(Ordering::SeqCst) {
            return Err(stopped());
        }
        if self.credential()?.is_some() {
            return Err(msg!(gameJournalLogOutFirst));
        }
        let origin = match server.map(str::trim).filter(|s| !s.is_empty()) {
            Some(input) => client::server_origin(input)?,
            None => DEFAULT_SERVER.to_string(),
        };
        let mut current = self.active.load(Ordering::SeqCst);
        loop {
            if current > id {
                return Err(stopped());
            }
            match self
                .active
                .compare_exchange(current, id, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(now) => current = now,
            }
        }
        if id < self.floor.load(Ordering::SeqCst) {
            _ = self
                .active
                .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
            return Err(stopped());
        }
        // Saved only once this attempt won, so a losing one never leaves its address behind.
        let stored = (origin != DEFAULT_SERVER).then_some(origin.as_str());
        if let Err(e) = self
            .conn()
            .and_then(|conn| db::set_setting(&conn, &server_key(), stored).map_err(Msg::from))
        {
            _ = self
                .active
                .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
            return Err(e);
        }
        self.stop.notify_waiters();
        Ok(origin)
    }

    pub fn page(&self, id: u64) -> Option<String> {
        let page = self.page.lock().unwrap_or_else(|e| e.into_inner());
        page.as_ref()
            .filter(|(of, _)| *of == id && self.alive(id))
            .map(|(_, url)| url.clone())
    }

    /// Stores the credential if attempt `id` still runs, claiming it first, so a cancel either comes first and
    /// nothing is stored, or after and the log-in stands. False when it was stopped.
    fn commit(&self, id: u64, credential: &Credential) -> Result<bool, Msg> {
        let mut life = self.life();
        if self
            .active
            .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(false);
        }
        self.store.save(Some(&credential.to_json()))?;
        // A keyring unlock prompt can hold `save` for a while; a stop meanwhile still wins.
        if self.floor.load(Ordering::SeqCst) > id {
            if let Err(e) = self.store.save(None) {
                tracing::warn!("forgetting a stopped Game Journal log-in: {e}");
                self.bump(&mut life);
            }
            return Ok(false);
        }
        self.bump(&mut life);
        self.set_dot(false);
        Ok(true)
    }

    /// Call with `life` held.
    fn clear_avatars(&self, keep: Option<&Path>) {
        for entry in fs_err::read_dir(&self.avatars)
            .into_iter()
            .flatten()
            .flatten()
        {
            if Some(entry.path().as_path()) != keep {
                _ = fs_err::remove_file(entry.path());
            }
        }
    }

    /// Call with `life` held.
    fn clear_profile(&self) {
        self.clear_avatars(None);
        self.clear_artwork();
        let cleared = self.conn().and_then(|conn| {
            db::set_setting(&conn, &profile_key(), None)?;
            artwork::forget(&conn).map_err(Msg::from)
        });
        if let Err(e) = cleared {
            tracing::warn!("forgetting the Game Journal profile: {e}");
        }
    }

    /// Log out here: forgets the credential (the keyring first, whatever SQLite does) and returns it, so it can be
    /// revoked on the server after. The dot goes down only when a credential was removed.
    fn take(&self) -> Result<Option<Credential>, Msg> {
        let mut life = self.life();
        let credential = self.credential()?;
        let latched = self.latched().is_some();
        if credential.is_none() && !latched {
            return Ok(None);
        }
        self.store.save(None)?;
        self.bump(&mut life);
        self.clear_profile();
        self.set_dot(false);
        Ok(credential)
    }

    /// Game Journal answered 401 for generation `generation`: forget it and raise the dot, unless a newer
    /// generation replaced it. A keyring that refuses is latched and retried.
    fn lose(&self, generation: u64) -> Result<bool, Msg> {
        let mut life = self.life();
        if *life != generation {
            return Ok(false);
        }
        if let Err(e) = self.store.save(None) {
            *self.latched.lock().unwrap_or_else(|e| e.into_inner()) = Some((generation, e.clone()));
            return Err(e);
        }
        self.bump(&mut life);
        self.clear_profile();
        self.set_dot(true);
        tracing::info!("Game Journal ended the session; logged out");
        Ok(true)
    }

    pub fn profile(&self, credential: &Credential) -> Option<Me> {
        let json = db::setting(&self.conn().ok()?, &profile_key()).ok()??;
        let profile: Profile = serde_json::from_str(&json).ok()?;
        (profile.credential == credential.id).then_some(profile.me)
    }

    /// The cached avatar for `url`, named by the URL, so a new URL never shows the old picture.
    pub fn avatar_file(&self, url: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let hash = crate::tools::hex(&Sha256::digest(url.as_bytes()));
        self.avatars.join(format!("{}.jpg", &hash[..16]))
    }

    /// Stores what `GET /me` answered for `generation`, unless that generation has ended since. `jpeg` is the
    /// avatar, already made small (`small_avatar`).
    fn save_profile(&self, generation: u64, credential: &str, me: &Me, jpeg: Option<Vec<u8>>) {
        let life = self.life();
        if *life != generation {
            return;
        }
        let file = me.avatar_url.as_deref().map(|url| self.avatar_file(url));
        if let (Some(file), Some(jpeg)) = (&file, jpeg) {
            let tmp = file.with_extension("tmp");
            let written = fs_err::create_dir_all(&self.avatars)
                .and_then(|()| fs_err::write(&tmp, &jpeg))
                .and_then(|()| fs_err::rename(&tmp, file));
            if let Err(e) = written {
                tracing::warn!("Game Journal avatar: {e}");
            }
        }
        self.clear_avatars(file.as_deref());
        let json = serde_json::to_string(&Profile {
            credential: credential.into(),
            me: me.clone(),
        })
        .expect("a profile serializes");
        let saved = self.conn().and_then(|conn| {
            db::set_setting(&conn, &profile_key(), Some(&json)).map_err(Msg::from)
        });
        if let Err(e) = saved {
            tracing::warn!("saving the Game Journal profile: {e}");
        }
        drop(life);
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

    async fn stopped(&self, id: u64) {
        loop {
            let notified = self.stop.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.alive(id) {
                return;
            }
            notified.await;
        }
    }

    /// Sleeps `pause` unless attempt `id` is stopped first; true when it should keep going.
    async fn wait(&self, id: u64, pause: Duration) -> bool {
        tokio::select! {
            () = tokio::time::sleep(pause) => self.alive(id),
            () = self.stopped(id) => false,
        }
    }

    /// Counts work that may still end a session on the server, until dropped (`drain`).
    fn hold(self: &Arc<Self>) -> Hold<S> {
        self.late.fetch_add(1, Ordering::SeqCst);
        Hold(Arc::clone(self))
    }

    fn late(self: &Arc<Self>, work: impl Future<Output = ()> + Send + 'static) {
        let hold = self.hold();
        tauri::async_runtime::spawn(async move {
            work.await;
            drop(hold);
        });
    }

    /// Waits for running attempts, commits, log-outs and their revocations; bounded by the caller at exit.
    pub async fn drain(&self) {
        loop {
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.late.load(Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }

    /// One `/device/token` poll that a stop interrupts at once. If the server still answers with a token after
    /// that, the session it made is ended again in the background.
    async fn poll_once(self: &Arc<Self>, id: u64, client: &Client, device: &str) -> Poll {
        let mut request = Box::pin({
            let (client, device) = (client.clone(), device.to_string());
            async move { client.device_token(&device).await }
        });
        tokio::select! {
            answer = &mut request => answer,
            () = self.stopped(id) => {
                let origin = client.clone();
                self.late(async move {
                    if let Poll::Approved(token) = request.await {
                        end_session(&origin.with_token(token)).await;
                    }
                });
                Poll::Stopped
            }
        }
    }

    /// Logs in as attempt `id` (from `reserve`) against `server`: hands the code to `on_code`, opens the approval
    /// page with `open`, polls until the owner approves or denies, the code expires, or the attempt is stopped, then
    /// stores the credential and reads the profile.
    pub async fn log_in(
        self: &Arc<Self>,
        id: u64,
        server: Option<String>,
        on_code: impl FnOnce(SignInCode),
        open: impl Fn(&str),
    ) -> Result<(), Msg> {
        let origin = self.run(move |s| s.begin(id, server.as_deref())).await?;
        let result = self.attempt(id, &origin, on_code, open).await;
        _ = self
            .active
            .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
        result?;
        // The outcome shows at once; the profile follows (`refresh` coalesces with the UI's own ask).
        let this = Arc::clone(self);
        tauri::async_runtime::spawn(async move { this.refresh().await });
        Ok(())
    }

    async fn attempt(
        self: &Arc<Self>,
        id: u64,
        origin: &str,
        on_code: impl FnOnce(SignInCode),
        open: impl Fn(&str),
    ) -> Result<(), Msg> {
        let _hold = self.hold();
        let stopped = || msg!(gameJournalLogInStopped);
        let client = Client::new(origin, None)?;
        let code = tokio::select! {
            code = client.device_code() => code?,
            () = self.stopped(id) => return Err(stopped()),
        };
        let started = tokio::time::Instant::now();
        let page = client.device_page(&code.user_code);
        {
            let mut slot = self.page.lock().unwrap_or_else(|e| e.into_inner());
            if !self.alive(id) {
                return Err(stopped());
            }
            *slot = Some((id, page.clone()));
        }
        on_code(SignInCode {
            user_code: auth::format_user_code(&code.user_code),
            page: client.device_page_label(),
        });
        if !self.alive(id) {
            return Err(stopped());
        }
        open(&page);
        let device = code.device_code.as_str();
        let token = auth::poll_until_done(
            code.interval,
            code.expires_in,
            || started.elapsed(),
            || self.poll_once(id, &client, device),
            |pause| self.wait(id, pause),
        )
        .await?;
        let credential = Credential::new(origin, token);
        let committed = self
            .run({
                let credential = credential.clone();
                move |s| s.commit(id, &credential)
            })
            .await;
        if !matches!(committed, Ok(true)) {
            // Stopped while the server was answering, or the keyring refused it: end that session again.
            let client = client.with_token(credential.token);
            self.late(async move { end_session(&client).await });
        }
        match committed {
            Ok(true) => Ok(()),
            Ok(false) => Err(stopped()),
            Err(e) => Err(e),
        }
    }

    /// Reads the profile from `GET /api/v1/me` and stores it with its avatar; an HTTP 401 logs out and raises the
    /// dot. Fails quietly otherwise. Applies only to the generation that asked; a refresh asked for while another
    /// runs for the same generation takes that one's answer.
    pub async fn refresh(self: &Arc<Self>) {
        let wanted = self.generation.load(Ordering::SeqCst);
        let mut last = match self.refreshing.try_lock() {
            Ok(last) => last,
            Err(_) => {
                let last = self.refreshing.lock().await;
                if *last == Some(wanted) {
                    return;
                }
                last
            }
        };
        let (generation, credential) = self.run(Self::snapshot).await;
        *last = Some(generation);
        if self.latched().is_some() {
            if let Err(e) = self.run(move |s| s.lose(generation)).await {
                tracing::warn!("forgetting the Game Journal log-in: {e}");
            }
            return;
        }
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
                let id = credential.id;
                self.run(move |s| {
                    let jpeg = bytes.and_then(|b| small_avatar(&b));
                    s.save_profile(generation, &id, &me, jpeg);
                })
                .await;
                // The status sync waits for the profile, which names the account.
                self.wake_sync();
            }
            Err(ApiError::Unauthorized) => {
                if let Err(e) = self.run(move |s| s.lose(generation)).await {
                    tracing::warn!("forgetting the Game Journal log-in: {e}");
                }
            }
            Err(e) => tracing::warn!("Game Journal profile: {e:?}"),
        }
    }

    /// Forgets the log-in here first, then ends the session on the server in the background.
    pub async fn log_out(self: &Arc<Self>) -> Result<(), Msg> {
        let _hold = self.hold();
        if let Some(credential) = self.run(Self::take).await? {
            match Client::new(&credential.origin, Some(credential.token)) {
                Ok(client) => self.late(async move { end_session(&client).await }),
                Err(e) => tracing::warn!("ending the Game Journal session: {e}"),
            }
        }
        Ok(())
    }
}

struct Hold<S: CredentialStore>(Arc<Session<S>>);

impl<S: CredentialStore> Drop for Hold<S> {
    fn drop(&mut self) {
        if self.0.late.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.drained.notify_waiters();
        }
    }
}

/// `DELETE /api/v1/session`, best effort.
async fn end_session(client: &Client) {
    if let Err(e) = client.sign_out().await {
        tracing::warn!("ending the Game Journal session: {e:?}");
    }
}

/// The avatar as a 96 px JPEG; `None` when it isn't a PNG or JPEG or is over 4096 px a side.
pub fn small_avatar(bytes: &[u8]) -> Option<Vec<u8>> {
    let small = || -> image::ImageResult<Option<Vec<u8>>> {
        let mut reader =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
        if !matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
        ) {
            return Ok(None);
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(128 << 20);
        reader.limits(limits);
        let small = image::DynamicImage::ImageRgb8(reader.decode()?.thumbnail(96, 96).to_rgb8());
        let mut jpeg = Vec::new();
        small.write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )?;
        Ok(Some(jpeg))
    };
    small().unwrap_or_else(|e| {
        tracing::warn!("Game Journal avatar: {e}");
        None
    })
}

#[cfg(test)]
mod tests;
