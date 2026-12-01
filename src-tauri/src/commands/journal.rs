//! The game page's Journal tab: journal entries and a review per card, kept on this PC. Every command answers with
//! the tab as it now is.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use tauri::{AppHandle, Manager};

use super::lists::copy_keys;
use super::{AppState, Res, blocking, open_db};
use crate::cache::journal::{self, EntryFields, JournalView, ReviewFields};
use crate::library::Error;
use crate::msg::Msg;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Runs `f` on the card with this key (its copy keys, target first), then reads its tab.
async fn on_card(
    app: AppHandle,
    key: String,
    f: impl FnOnce(&Connection, &[String]) -> Result<(), Error> + Send + 'static,
) -> Res<JournalView> {
    blocking(move || {
        let state = app.state::<AppState>();
        let keys = copy_keys(&state, &key)?;
        let conn = open_db(&state).ok_or(msg!(noDb))?;
        f(&conn, &keys).map_err(Msg::from)?;
        journal::view(&conn, &keys).map_err(Msg::from)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn journal(app: AppHandle, key: String) -> Res<JournalView> {
    on_card(app, key, |_, _| Ok(())).await
}

/// A new entry when `id` is null, else an edit of that entry.
#[tauri::command]
#[specta::specta]
pub async fn save_journal_entry(
    app: AppHandle,
    key: String,
    id: Option<String>,
    fields: EntryFields,
) -> Res<JournalView> {
    on_card(app, key, move |conn, keys| {
        journal::save_entry(conn, keys, id.as_deref(), &fields, now_ms()).map(drop)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_journal_entry(app: AppHandle, key: String, id: String) -> Res<JournalView> {
    on_card(app, key, move |conn, keys| {
        journal::delete_entry(conn, keys, &id, now_ms())
    })
    .await
}

/// A new review when `id` is null, else an edit of the card's review.
#[tauri::command]
#[specta::specta]
pub async fn save_review(
    app: AppHandle,
    key: String,
    id: Option<String>,
    fields: ReviewFields,
) -> Res<JournalView> {
    on_card(app, key, move |conn, keys| {
        journal::save_review(conn, keys, id.as_deref(), &fields, now_ms()).map(drop)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_review(app: AppHandle, key: String, id: String) -> Res<JournalView> {
    on_card(app, key, move |conn, keys| {
        journal::delete_review(conn, keys, &id, now_ms())
    })
    .await
}
