//! Logging in to Game Journal from Settings. `gamejournal::Session` owns the lifecycle; these commands only bridge it
//! to the UI. The token never reaches the UI or the log.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager};

use super::{AppState, Res, allow, blocking};
use crate::gamejournal::SignInCode;
use crate::gamejournal::client::DEFAULT_SERVER;
use crate::gamejournal::statuses::Card;
use crate::library::ProviderKind;
use crate::msg::Msg;

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GameJournalView {
    /// The logged-in session's server, else the server address set here.
    pub(super) server: String,
    pub(super) default_server: &'static str,
    pub(super) logged_in: bool,
    /// From the last `GET /api/v1/me` with this log-in; `None` until one answered.
    pub(super) account: Option<Account>,
    /// Game Journal ended the session (a 401): the Settings dot until a log-in or Dismiss.
    pub(super) attention: bool,
    /// The keyring can't be read, or refused to forget a session Game Journal ended.
    pub(super) error: Option<Msg>,
    /// When a sync with this log-in last completed with nothing left over, in Unix seconds.
    pub(super) synced: Option<i64>,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub(super) username: String,
    pub(super) display_name: String,
    /// The avatar file, for the asset protocol; its name changes with the avatar's URL.
    pub(super) avatar: Option<String>,
}

pub(super) fn view(app: &AppHandle) -> Res<GameJournalView> {
    let session = &app.state::<AppState>().game_journal;
    let (credential, read_error) = match session.credential() {
        Ok(credential) => (credential, None),
        Err(e) => (None, Some(e)),
    };
    let account = credential
        .as_ref()
        .and_then(|c| session.profile(c))
        .map(|me| Account {
            avatar: me
                .avatar_url
                .as_deref()
                .map(|url| session.avatar_file(url))
                .filter(|file| file.exists())
                .and_then(|file| allow(app, file)),
            username: me.username,
            display_name: me.display_name,
        });
    Ok(GameJournalView {
        server: match &credential {
            Some(c) => c.origin.clone(),
            None => session.server()?,
        },
        default_server: DEFAULT_SERVER,
        logged_in: credential.is_some(),
        account,
        attention: session.attention(),
        error: read_error.or_else(|| session.latched()),
        synced: credential.as_ref().and_then(|c| session.statuses_synced(c)),
    })
}

/// Opens a page of the server: https, or a local http server in a debug build (`client::server_origin`).
fn open(url: &str) -> Res<()> {
    if cfg!(debug_assertions) && url.starts_with("http://") {
        return crate::platform::shell_open(url).map_err(Msg::from);
    }
    crate::platform::open_url(url).map_err(Msg::from)
}

/// The library carries the dot and the art version, so the next poll re-reads it when `work` moved either.
async fn publish<T>(app: &AppHandle, work: impl Future<Output = T>) -> T {
    let state = app.state::<AppState>();
    let journal = &state.game_journal;
    let before = (journal.attention(), journal.artwork_version());
    let result = work.await;
    if (journal.attention(), journal.artwork_version()) != before {
        state.lock().library_changed = true;
    }
    result
}

async fn view_now(app: AppHandle) -> Res<GameJournalView> {
    blocking(move || view(&app)).await
}

/// Settings' Game Journal row, refreshed from the server when logged in.
#[tauri::command]
#[specta::specta]
pub async fn game_journal(app: AppHandle) -> Res<GameJournalView> {
    let session = app.state::<AppState>().game_journal.clone();
    publish(&app, session.refresh()).await;
    view_now(app).await
}

/// An id for the next log-in, so it can be cancelled before it starts.
#[tauri::command]
#[specta::specta]
pub fn game_journal_reserve(app: AppHandle) -> u64 {
    app.state::<AppState>().game_journal.reserve()
}

/// Logs in as `attempt` against `server`, the address the owner sees (`None` for the default), saving it first:
/// sends the code to show through `on_code`, opens the approval page, and waits for the owner. A newer log-in, Cancel,
/// leaving Accounts, closing Settings, hiding the window and quitting stop it.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_log_in(
    app: AppHandle,
    attempt: u64,
    server: Option<String>,
    on_code: Channel<SignInCode>,
) -> Res<GameJournalView> {
    let session = app.state::<AppState>().game_journal.clone();
    // A log-in belongs to the window: one asked for just before it hid never starts.
    let visible = app
        .get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false));
    if !visible {
        session.cancel(attempt);
        return Err(msg!(gameJournalLogInStopped));
    }
    let log_in = session.log_in(
        attempt,
        server,
        |code| {
            if let Err(e) = on_code.send(code) {
                tracing::warn!("showing the Game Journal code: {e}");
            }
        },
        |url| {
            if let Err(e) = open(url) {
                tracing::warn!("opening the Game Journal log-in page: {e}");
            }
        },
    );
    publish(&app, log_in).await?;
    app.state::<AppState>().game_journal.wake_sync();
    view_now(app).await
}

/// Stops log-in `attempt`, running or queued. Never waits.
#[tauri::command]
#[specta::specta]
pub fn game_journal_log_in_cancel(app: AppHandle, attempt: u64) {
    app.state::<AppState>().game_journal.cancel(attempt);
}

/// The window hid or the app is quitting: every log-in stops.
pub fn stop_log_in(app: &AppHandle) {
    app.state::<AppState>().game_journal.stop_all();
}

/// Last at exit: up to 2 s for stopped log-ins and log-outs to end their sessions on the server.
pub fn drain_on_exit(app: &AppHandle) {
    let session = app.state::<AppState>().game_journal.clone();
    tauri::async_runtime::block_on(async move {
        _ = tokio::time::timeout(Duration::from_secs(2), session.drain()).await;
    });
}

#[tauri::command]
#[specta::specta]
pub async fn game_journal_open_page(app: AppHandle, attempt: u64) -> Res<()> {
    match app.state::<AppState>().game_journal.page(attempt) {
        Some(url) => open(&url),
        None => Err(msg!(gameJournalLogInStopped)),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn game_journal_log_out(app: AppHandle) -> Res<()> {
    let session = app.state::<AppState>().game_journal.clone();
    publish(&app, session.log_out()).await
}

/// When a sync last completed, if one did since Guild started; reads neither the keyring nor the server.
#[tauri::command]
#[specta::specta]
pub fn game_journal_synced(app: AppHandle) -> Option<i64> {
    app.state::<AppState>().game_journal.synced_lately()
}

#[tauri::command]
#[specta::specta]
pub async fn game_journal_dismiss(app: AppHandle) {
    let session = app.state::<AppState>().game_journal.clone();
    publish(&app, blocking(move || session.dismiss())).await;
}

/// The first sync waits this long after start, so the start-up scans come first.
const SYNC_AFTER_START: Duration = Duration::from_secs(10);
/// Changes this close together go up in one sync.
const SYNC_SETTLE: Duration = Duration::from_secs(3);
const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
/// The window coming back wakes a sync at most this often.
const SYNC_ON_FOCUS: Duration = Duration::from_secs(30);
/// The UI reads the Journal tab again on this event: a sync changed journal entries or reviews.
const JOURNAL_SYNCED: &str = "journal-synced";

/// Syncs play statuses, journal entries and reviews with Game Journal while logged in: after start, after a change here,
/// when the window gets focus again and every 5 minutes, one sync at a time. Never during the scroll benchmark.
pub(super) fn start_sync(app: &AppHandle) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if super::library::bench_speed().is_some() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let session = app.state::<AppState>().game_journal.clone();
        tokio::time::sleep(SYNC_AFTER_START).await;
        loop {
            sync(&app).await;
            tokio::select! {
                () = tokio::time::sleep(SYNC_EVERY) => {}
                () = session.woken() => {
                    while tokio::time::timeout(SYNC_SETTLE, session.woken()).await.is_ok() {}
                }
            }
        }
    });
}

/// The main window got focus: a sync soon, when logged in and none was woken this way in the last 30 s.
pub fn sync_on_focus(app: &AppHandle) {
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < SYNC_ON_FOCUS) {
            return;
        }
        *last = Some(Instant::now());
    }
    let session = app.state::<AppState>().game_journal.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !session.known_logged_out() {
            session.wake_sync();
        }
    });
}

async fn sync(app: &AppHandle) {
    let state = app.state::<AppState>();
    let session = state.game_journal.clone();
    // Logged out: no keyring read and no copy of the library.
    if blocking(move || session.known_logged_out()).await {
        return;
    }
    let cards: Vec<Card> = {
        let s = state.lock();
        s.entries
            .iter()
            .map(|e| Card {
                key: e.key.clone(),
                keys: e.copies.iter().map(|&i| s.games[i].key()).collect(),
                epic_cover: e
                    .copies
                    .iter()
                    .map(|&i| &s.games[i])
                    .find(|g| g.provider == ProviderKind::Epic)
                    .and_then(|g| g.art.cover.url.clone()),
            })
            .collect()
    };
    let session = state.game_journal.clone();
    let still: crate::gamejournal::statuses::Still = {
        let app = app.clone();
        std::sync::Arc::new(move |key: &str, keys: &[String]| {
            let state = app.state::<AppState>();
            let s = state.lock();
            crate::entries::find(&s.entries, &s.games, key).is_some_and(|e| {
                e.key == key
                    && e.copies
                        .iter()
                        .map(|&i| s.games[i].key())
                        .eq(keys.iter().cloned())
            })
        })
    };
    let (statuses, writing) = publish(app, session.sync(cards, still)).await;
    publish(app, state.game_journal.sync_artwork()).await;
    if writing && let Err(e) = app.emit_to("main", JOURNAL_SYNCED, ()) {
        tracing::warn!("telling the Journal tab: {e}");
    }
    if statuses > 0 {
        let app = app.clone();
        let reread = blocking(move || super::lists::reread(&app.state::<AppState>())).await;
        if let Err(e) = reread {
            tracing::warn!("reading play statuses from Game Journal: {e}");
        }
    }
}
