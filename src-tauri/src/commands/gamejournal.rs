//! Logging in to Game Journal from Settings. `gamejournal::Session` owns the lifecycle; these commands only bridge it
//! to the UI. The token never reaches the UI or the log.

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::{AppState, Res, allow, blocking};
use crate::gamejournal::SignInCode;
use crate::gamejournal::client::DEFAULT_SERVER;
use crate::msg::Msg;
use crate::settings;

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GameJournalView {
    /// The logged-in session's server, else the server address setting.
    pub(super) server: String,
    pub(super) default_server: &'static str,
    pub(super) logged_in: bool,
    /// From the last `GET /api/v1/me`; `None` until one answered.
    pub(super) account: Option<Account>,
    /// Game Journal ended the session (a 401): the Settings dot until a log-in or Dismiss.
    pub(super) attention: bool,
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
    let conn = crate::cache::db::open(&app.state::<AppState>().dirs.db)?;
    let credential = session
        .credential()
        .inspect_err(|e| tracing::warn!("reading the Game Journal log-in: {e}"))
        .ok()
        .flatten();
    let account = credential
        .as_ref()
        .and_then(|_| session.profile())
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
            None => settings::gamejournal_server(&conn)?,
        },
        default_server: DEFAULT_SERVER,
        logged_in: credential.is_some(),
        account,
        attention: session.attention(),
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

/// Logs in with the device flow: sends the code to show through `on_code`, opens the approval page, and waits for
/// the owner. A new log-in stops the last; so do Cancel, closing Settings or the window, and quitting.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_log_in(
    app: AppHandle,
    on_code: Channel<SignInCode>,
) -> Res<GameJournalView> {
    let session = app.state::<AppState>().game_journal.clone();
    let result = session
        .log_in(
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

#[tauri::command]
#[specta::specta]
pub async fn game_journal_log_in_cancel(app: AppHandle) {
    let session = app.state::<AppState>().game_journal.clone();
    blocking(move || session.cancel()).await;
}

/// Stops a running log-in: the window closed or hid, or the app is quitting.
pub fn stop_log_in(app: &AppHandle) {
    app.state::<AppState>().game_journal.cancel();
}

/// Opens the running log-in's approval page again.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_open_page(app: AppHandle) -> Res<()> {
    let session = app.state::<AppState>().game_journal.clone();
    match blocking(move || session.page()).await {
        Some(url) => open(&url),
        None => Err(msg!(gameJournalLogInStopped)),
    }
}

/// Ends the session on the server (best effort), then forgets it here.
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
    blocking(move || session.set_attention(false)).await;
    publish(&app);
}
