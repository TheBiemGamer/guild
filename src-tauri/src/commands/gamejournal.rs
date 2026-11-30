//! Logging in to Game Journal from Settings. `gamejournal::Session` owns the lifecycle; these commands only bridge it
//! to the UI. The token never reaches the UI or the log.

use std::time::Duration;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::{AppState, Res, allow, blocking};
use crate::gamejournal::SignInCode;
use crate::gamejournal::client::DEFAULT_SERVER;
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
    })
}

/// Opens a page of the server: https, or a local http server in a debug build (`client::server_origin`).
fn open(url: &str) -> Res<()> {
    if cfg!(debug_assertions) && url.starts_with("http://") {
        return crate::platform::shell_open(url).map_err(Msg::from);
    }
    crate::platform::open_url(url).map_err(Msg::from)
}

/// The dot may have changed: the next poll re-reads the library, which carries it.
fn publish(app: &AppHandle) {
    app.state::<AppState>().lock().library_changed = true;
}

async fn view_now(app: AppHandle) -> Res<GameJournalView> {
    blocking(move || view(&app)).await
}

/// Settings' Game Journal row, refreshed from the server when logged in.
#[tauri::command]
#[specta::specta]
pub async fn game_journal(app: AppHandle) -> Res<GameJournalView> {
    let session = app.state::<AppState>().game_journal.clone();
    session.refresh().await;
    publish(&app);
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
    let result = session
        .log_in(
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
        )
        .await;
    publish(&app);
    result?;
    view_now(app).await
}

/// Stops log-in `attempt`, running or queued. Never waits.
#[tauri::command]
#[specta::specta]
pub fn game_journal_log_in_cancel(app: AppHandle, attempt: u64) {
    app.state::<AppState>().game_journal.cancel(attempt);
}

/// The window hid: every log-in stops.
pub fn stop_log_in(app: &AppHandle) {
    app.state::<AppState>().game_journal.stop_all();
}

/// Quitting: every log-in stops, and a session ended a moment ago gets up to 2 s to be revoked.
pub fn exit(app: &AppHandle) {
    let session = app.state::<AppState>().game_journal.clone();
    session.stop_all();
    tauri::async_runtime::block_on(async move {
        _ = tokio::time::timeout(Duration::from_secs(2), session.drain()).await;
    });
}

/// Opens log-in `attempt`'s approval page again.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_open_page(app: AppHandle, attempt: u64) -> Res<()> {
    match app.state::<AppState>().game_journal.page(attempt) {
        Some(url) => open(&url),
        None => Err(msg!(gameJournalLogInStopped)),
    }
}

/// Forgets the log-in here, then ends the session on the server in the background.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_log_out(app: AppHandle) -> Res<()> {
    let session = app.state::<AppState>().game_journal.clone();
    let result = session.log_out().await;
    publish(&app);
    result
}

/// Takes the dot down without logging in again.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_dismiss(app: AppHandle) {
    let session = app.state::<AppState>().game_journal.clone();
    blocking(move || session.dismiss()).await;
    publish(&app);
}
