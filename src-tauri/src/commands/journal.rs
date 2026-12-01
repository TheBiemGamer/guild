//! The game page's Journal tab: journal entries and a review per card, kept on this PC. Every command answers with
//! the tab as it now is.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use tauri::{AppHandle, Manager};

use super::lists::copy_keys;
use super::{AppState, Res, blocking, open_db};
use crate::cache::journal::{self, EntryForm, JournalView, ReviewForm, Writer};
use crate::gamejournal::writing::{self, KeepSide, Kind};
use crate::library::Error;
use crate::msg::Msg;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Runs `f` on the card with this key (its copy keys, target first) as the account logged in, then reads its tab as
/// that account sees it. A change wakes the Game Journal sync.
async fn on_card(
    app: AppHandle,
    key: String,
    f: impl FnOnce(&Connection, &[String], Writer) -> Result<(), Error> + Send + 'static,
) -> Res<JournalView> {
    blocking(move || {
        let state = app.state::<AppState>();
        let keys = copy_keys(&state, &key)?;
        let conn = open_db(&state).ok_or(msg!(noDb))?;
        let scope = state.game_journal.active_scope();
        let writer = Writer {
            scope: scope.as_deref(),
            now_ms: now_ms(),
        };
        f(&conn, &keys, writer).map_err(Msg::from)?;
        state.game_journal.wake_sync();
        tab(&conn, &keys, writer.scope)
    })
    .await
}

/// The card's tab as the account `scope` sees it, with the session a new entry would take.
fn tab(conn: &Connection, keys: &[String], scope: Option<&str>) -> Res<JournalView> {
    let mut view = journal::view(conn, keys, scope)?;
    view.session_minutes = journal::last_session(conn, keys, now_ms() / 1000)?;
    Ok(view)
}

#[tauri::command]
#[specta::specta]
pub async fn journal(app: AppHandle, key: String) -> Res<JournalView> {
    blocking(move || {
        let state = app.state::<AppState>();
        let keys = copy_keys(&state, &key)?;
        let conn = open_db(&state).ok_or(msg!(noDb))?;
        let scope = state.game_journal.active_scope();
        tab(&conn, &keys, scope.as_deref())
    })
    .await
}

/// A new entry when `id` is null, else an edit of that entry as the editor showed it (`seen`), keeping what the form
/// doesn't show (`journal::entry_fields`).
#[tauri::command]
#[specta::specta]
pub async fn save_journal_entry(
    app: AppHandle,
    key: String,
    id: Option<String>,
    seen: Option<i64>,
    form: EntryForm,
) -> Res<JournalView> {
    on_card(app, key, move |conn, keys, w| {
        let fields = journal::entry_fields(conn, keys, id.as_deref(), &form, w.now_ms / 1000)?;
        let edit = id.as_deref().map(|id| (id, seen.unwrap_or(-1)));
        journal::save_entry(conn, keys, edit, &fields, w).map(drop)
    })
    .await
}

/// Deletes the entry as the tab showed it (`seen`).
#[tauri::command]
#[specta::specta]
pub async fn delete_journal_entry(
    app: AppHandle,
    key: String,
    id: String,
    seen: i64,
) -> Res<JournalView> {
    on_card(app, key, move |conn, keys, w| {
        journal::delete_entry(conn, keys, (&id, seen), w)
    })
    .await
}

/// A new review when `id` is null, else an edit of the card's review as the editor showed it (`seen`).
#[tauri::command]
#[specta::specta]
pub async fn save_review(
    app: AppHandle,
    key: String,
    id: Option<String>,
    seen: Option<i64>,
    form: ReviewForm,
) -> Res<JournalView> {
    on_card(app, key, move |conn, keys, w| {
        let fields = journal::review_fields(conn, id.as_deref(), &form)?;
        let edit = id.as_deref().map(|id| (id, seen.unwrap_or(-1)));
        journal::save_review(conn, keys, edit, &fields, w).map(drop)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_review(app: AppHandle, key: String, id: String, seen: i64) -> Res<JournalView> {
    on_card(app, key, move |conn, keys, w| {
        journal::delete_review(conn, keys, (&id, seen), w)
    })
    .await
}

/// Settles a conflict on the card's entry (or, with `review`, its review) `id` by keeping one side, as the panel
/// showed it (`theirs`, Game Journal's revision; null when it is gone there).
#[tauri::command]
#[specta::specta]
pub async fn keep_version(
    app: AppHandle,
    key: String,
    id: String,
    review: bool,
    keep: KeepSide,
    theirs: Option<i64>,
) -> Res<JournalView> {
    let kind = if review { Kind::Review } else { Kind::Journal };
    on_card(app, key, move |conn, keys, w| {
        writing::resolve(conn, kind, keys, &id, (keep, theirs), w.scope)
    })
    .await
}
