//! Play status sync with Game Journal: Game Journal's changes come down through its status feed, then every card
//! whose status or copy keys changed since Game Journal last took them goes up. Newest wins by whole-second time and
//! a tie keeps what is there, on both sides (`.superpowers/2026-11-30-gamejournal-sync.md`, "Statuses").
//!
//! What Guild agreed with Game Journal is kept per account (`scope`: the server and the user id) and card in
//! `gj_status_sync`; the feed's cursor and the last full sync go in `settings`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Url;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::client::{ApiError, Client, ItemResult, Separate, StatusRow};
use super::{Credential, CredentialStore, Session, key};
use crate::cache::db;
use crate::library::Error;
use crate::msg::Msg;
use crate::view::PlayStatus;

/// Items per `POST`, the server's limit.
const BATCH: usize = 500;
/// Seconds to wait on a 429 that doesn't say how long.
const BUSY_WAIT: u64 = 60;

/// A library card as Game Journal sees it.
pub struct Card {
    /// The entry's key: the Steam copy's when merged.
    pub key: String,
    /// Every copy's key, the Steam copy's first.
    pub keys: Vec<String>,
    /// The Epic copy's cover (`DieselGameBoxTall`), sent with an Epic-only card's first push.
    pub epic_cover: Option<String>,
}

fn feed_key() -> String {
    key("gamejournal_statuses")
}

/// The feed's position and when a sync last ran to the end, for one account.
#[derive(Serialize, Deserialize, Default)]
struct Feed {
    scope: String,
    cursor: Option<String>,
    synced: Option<i64>,
}

/// Another account's feed reads as a fresh one.
fn feed(conn: &Connection, scope: &str) -> Result<Feed, Error> {
    let stored = db::setting(conn, &feed_key())?
        .and_then(|json| serde_json::from_str::<Feed>(&json).ok())
        .filter(|f| f.scope == scope);
    Ok(stored.unwrap_or_else(|| Feed {
        scope: scope.into(),
        ..Feed::default()
    }))
}

fn save_feed(conn: &Connection, feed: &Feed) -> Result<(), Error> {
    let json = serde_json::to_string(feed).expect("a feed position serializes");
    db::set_setting(conn, &feed_key(), Some(&json))
}

/// What Guild and Game Journal last agreed on for a card.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The copy keys last pushed; `None` until a push (a status taken from the feed alone).
    keys: Option<Vec<String>>,
    status: PlayStatus,
    at: i64,
    /// The card's game, and the games its `separate` keys stayed on.
    game_id: Option<String>,
    separate: Vec<Separate>,
}

fn rows(conn: &Connection, scope: &str) -> Result<HashMap<String, Row>, Error> {
    let mut stmt = conn.prepare(
        "SELECT card, keys, status, at, game_id, separate FROM gj_status_sync WHERE scope = ?1",
    )?;
    let rows = stmt.query_map([scope], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (card, keys, status, at, game_id, separate) = row?;
        let Some(status) = local_status(&status) else {
            continue;
        };
        out.insert(
            card,
            Row {
                keys: keys.and_then(|k| serde_json::from_str(&k).ok()),
                status,
                at,
                game_id,
                separate: separate
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
            },
        );
    }
    Ok(out)
}

fn save_row(conn: &Connection, scope: &str, card: &str, row: &Row) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO gj_status_sync (scope, card, keys, status, at, game_id, separate)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(scope, card) DO UPDATE SET keys = excluded.keys, status = excluded.status,
             at = excluded.at, game_id = excluded.game_id, separate = excluded.separate",
        params![
            scope,
            card,
            row.keys.as_ref().map(json),
            row.status.as_str(),
            row.at,
            row.game_id,
            (!row.separate.is_empty()).then(|| json(&row.separate)),
        ],
    )?;
    Ok(())
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("plain data serializes")
}

fn local_status(name: &str) -> Option<PlayStatus> {
    serde_json::from_value(serde_json::Value::String(name.to_ascii_lowercase())).ok()
}

/// Whole seconds; a fraction (a time Game Journal clamped to its clock) is dropped.
fn seconds(at: &str) -> Option<i64> {
    Some(at.parse::<jiff::Timestamp>().ok()?.as_second())
}

fn iso(at: i64) -> String {
    jiff::Timestamp::from_second(at)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

/// The card's status: the one set last across its copies, a tie going to the smallest key (`view::newest_status`).
fn card_status(
    statuses: &HashMap<String, (PlayStatus, i64)>,
    keys: &[String],
) -> Option<(PlayStatus, i64)> {
    keys.iter()
        .filter_map(|k| statuses.get(k).map(|&(s, at)| (k, s, at)))
        .min_by_key(|&(k, _, at)| (std::cmp::Reverse(at), k))
        .map(|(_, s, at)| (s, at))
}

/// Game Journal keeps an Epic cover only from its own CDN.
fn epic_cover(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    (parsed.scheme() == "https"
        && parsed.host_str() == Some("cdn1.epicgames.com")
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && url.len() <= 2048)
        .then(|| url.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    copy_keys: Vec<String>,
    status: String,
    at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    epic_cover: Option<String>,
}

/// A card to push: its index in the cards, and the status sent.
struct Due {
    card: usize,
    status: PlayStatus,
    at: i64,
    epic_cover: Option<String>,
}

/// Why a sync stopped early.
#[derive(Debug)]
enum Stop {
    Api(ApiError),
    Db(Msg),
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<Msg> for Stop {
    fn from(e: Msg) -> Self {
        Self::Db(e)
    }
}

/// The feed's newest status for each card it names, by card index.
fn newest_per_card<'a>(
    cards: &[Card],
    agreed: &HashMap<String, Row>,
    feed: &'a [StatusRow],
) -> HashMap<usize, (PlayStatus, i64, HashSet<&'a str>, &'a StatusRow)> {
    let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_game: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, card) in cards.iter().enumerate() {
        for k in &card.keys {
            by_key.entry(k).or_default().push(i);
        }
        // A key kept on its own game still counts for the card, and so does the card's game when it lost a key.
        if let Some(row) = agreed.get(&card.key) {
            let games = row
                .game_id
                .iter()
                .chain(row.separate.iter().map(|s| &s.game_id));
            for game in games {
                by_game.entry(game).or_default().push(i);
            }
        }
    }
    let mut newest: HashMap<usize, (PlayStatus, i64, HashSet<&str>, &StatusRow)> = HashMap::new();
    for row in feed {
        let (Some(status), Some(at)) = (local_status(&row.status), seconds(&row.at)) else {
            tracing::warn!(
                game = row.game_id,
                "skipping an unreadable Game Journal status"
            );
            continue;
        };
        let mut matched: Vec<usize> = row
            .copy_keys
            .iter()
            .filter_map(|k| by_key.get(k.as_str()))
            .chain(by_game.get(row.game_id.as_str()))
            .flatten()
            .copied()
            .collect();
        matched.sort_unstable();
        matched.dedup();
        for card in matched {
            let slot = newest
                .entry(card)
                .or_insert_with(|| (status, at, HashSet::new(), row));
            slot.2.insert(&row.game_id);
            if at > slot.1 {
                (slot.0, slot.1, slot.3) = (status, at, row);
            }
        }
    }
    newest
}

impl<S: CredentialStore> Session<S> {
    /// Asks for a status sync soon (`woken`).
    pub fn wake_statuses(&self) {
        self.statuses.notify_one();
    }

    /// Returns once `wake_statuses` was called, also when that was before this waited.
    pub async fn woken(&self) {
        self.statuses.notified().await;
    }

    /// The account the status sync state belongs to: the server and the user id from `GET /me`.
    fn scope(&self, credential: &Credential) -> Option<String> {
        Some(format!(
            "{} {}",
            credential.origin,
            self.profile(credential)?.id
        ))
    }

    /// When the status sync last ran to the end for this log-in.
    pub fn statuses_synced(&self, credential: &Credential) -> Option<i64> {
        let scope = self.scope(credential)?;
        feed(&self.conn().ok()?, &scope).ok()?.synced
    }

    /// One status sync while logged in: the feed first, then the cards that changed. Quiet: a failure is logged and
    /// ends the run, and a 401 logs out. Returns how many cards took a status from Game Journal.
    pub async fn sync_statuses(self: &Arc<Self>, cards: Vec<Card>) -> usize {
        let (generation, credential) = self.run(Self::snapshot).await;
        let credential = match credential {
            Ok(Some(c)) => c,
            Ok(None) => return 0,
            Err(e) => {
                tracing::warn!("reading the Game Journal log-in: {e}");
                return 0;
            }
        };
        let scope = {
            let c = credential.clone();
            match self.run(move |s| s.scope(&c)).await {
                Some(scope) => scope,
                None => {
                    // No profile yet for this log-in: `GET /me` names the account (and handles a 401).
                    self.refresh().await;
                    let c = credential.clone();
                    let Some(scope) = self.run(move |s| s.scope(&c)).await else {
                        return 0;
                    };
                    scope
                }
            }
        };
        let client = match Client::new(&credential.origin, Some(credential.token)) {
            Ok(client) => client,
            Err(e) => {
                tracing::warn!("Game Journal client: {e}");
                return 0;
            }
        };
        let cards: Arc<Vec<Card>> = Arc::new(
            cards
                .into_iter()
                .filter_map(|mut c| {
                    c.keys.retain(|k| !k.starts_with("custom-"));
                    (!c.keys.is_empty()).then_some(c)
                })
                .collect(),
        );
        let taken = match self.pull(&client, &scope, &cards).await {
            Ok(taken) => taken,
            Err(stop) => {
                self.stopped_sync(generation, stop).await;
                return 0;
            }
        };
        match self.push(&client, &scope, &cards).await {
            Ok(()) => {
                let saved = self
                    .run(move |s| {
                        let conn = s.conn()?;
                        let mut f = feed(&conn, &scope)?;
                        f.synced = Some(crate::library::unix_now());
                        Ok::<_, Msg>(save_feed(&conn, &f)?)
                    })
                    .await;
                if let Err(e) = saved {
                    tracing::warn!("saving the Game Journal sync time: {e}");
                }
            }
            Err(stop) => self.stopped_sync(generation, stop).await,
        }
        taken
    }

    async fn stopped_sync(self: &Arc<Self>, generation: u64, stop: Stop) {
        match stop {
            Stop::Api(ApiError::Unauthorized) => {
                if let Err(e) = self.run(move |s| s.lose(generation)).await {
                    tracing::warn!("forgetting the Game Journal log-in: {e}");
                }
            }
            Stop::Api(e) => tracing::warn!("Game Journal status sync: {e:?}"),
            Stop::Db(e) => tracing::warn!("Game Journal status sync: {e}"),
        }
    }

    /// Reads the feed to its end, then takes each card's newest status where it beats the local one.
    async fn pull(
        self: &Arc<Self>,
        client: &Client,
        scope: &str,
        cards: &Arc<Vec<Card>>,
    ) -> Result<usize, Stop> {
        let mut since = {
            let scope = scope.to_string();
            self.run(move |s| Ok::<_, Msg>(feed(&s.conn()?, &scope)?))
                .await?
                .cursor
        };
        let mut rows = Vec::new();
        let cursor = loop {
            match client.statuses(since.as_deref()).await {
                Ok(page) => {
                    rows.extend(page.statuses);
                    if !page.has_more {
                        break page.cursor;
                    }
                    since = Some(page.cursor);
                }
                // A cursor the server can't continue (or no longer reads as this feed's): read everything again.
                Err(ApiError::CursorExpired | ApiError::InvalidInput) if since.is_some() => {
                    tracing::info!("the Game Journal status feed starts over");
                    rows.clear();
                    since = None;
                }
                Err(ApiError::RateLimited { retry_after }) => {
                    tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(BUSY_WAIT))).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let (scope, cards) = (scope.to_string(), Arc::clone(cards));
        Ok(self
            .run(move |s| s.take_feed(&scope, &cards, &rows, cursor))
            .await?)
    }

    fn take_feed(
        &self,
        scope: &str,
        cards: &[Card],
        feed_rows: &[StatusRow],
        cursor: String,
    ) -> Result<usize, Msg> {
        let mut conn = self.conn()?;
        let statuses = db::lists(&conn)?.status;
        let agreed = rows(&conn, scope)?;
        let mut taken = 0;
        for (i, (status, at, games, row)) in newest_per_card(cards, &agreed, feed_rows) {
            let card = &cards[i];
            if card_status(&statuses, &card.keys).is_some_and(|(_, local)| local >= at)
                || !db::take_status(&mut conn, &card.keys, status, at)?
            {
                continue;
            }
            taken += 1;
            let mut agreed = agreed.get(&card.key).cloned().unwrap_or(Row {
                keys: None,
                status,
                at,
                game_id: None,
                separate: Vec::new(),
            });
            (agreed.status, agreed.at) = (status, at);
            // Never pushed, and one game on Game Journal already holds all its keys: nothing to regroup, so the
            // status isn't sent back.
            if agreed.keys.is_none()
                && games.len() == 1
                && card.keys.iter().all(|k| row.copy_keys.contains(k))
            {
                agreed.keys = Some(card.keys.clone());
                agreed.game_id = Some(row.game_id.clone());
            }
            save_row(&conn, scope, &card.key, &agreed)?;
        }
        let mut f = feed(&conn, scope)?;
        f.cursor = Some(cursor);
        save_feed(&conn, &f)?;
        Ok(taken)
    }

    /// The cards whose status or copy keys differ from what Game Journal last took, skipping those it asked to wait.
    fn due(&self, scope: &str, cards: &[Card]) -> Result<Vec<Due>, Msg> {
        let conn = self.conn()?;
        let statuses = db::lists(&conn)?.status;
        let agreed = rows(&conn, scope)?;
        let now = Instant::now();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|_, until| *until > now);
        Ok(cards
            .iter()
            .enumerate()
            .filter(|(_, card)| !held.contains_key(&card.key))
            .filter_map(|(i, card)| {
                let (status, at) = card_status(&statuses, &card.keys)?;
                let row = agreed.get(&card.key);
                if row.is_some_and(|r| {
                    r.keys.as_ref() == Some(&card.keys) && (r.status, r.at) == (status, at)
                }) {
                    return None;
                }
                let first = row.is_none_or(|r| r.keys.is_none());
                let epic_only = matches!(card.keys.as_slice(), [k] if k.starts_with("epic-"));
                Some(Due {
                    card: i,
                    status,
                    at,
                    epic_cover: (first && epic_only)
                        .then(|| card.epic_cover.as_deref().and_then(epic_cover))
                        .flatten(),
                })
            })
            .collect())
    }

    /// Sends the changed cards, at most `BATCH` a request and one request at a time, and records what was taken.
    async fn push(
        self: &Arc<Self>,
        client: &Client,
        scope: &str,
        cards: &Arc<Vec<Card>>,
    ) -> Result<(), Stop> {
        let due = {
            let (scope, cards) = (scope.to_string(), Arc::clone(cards));
            self.run(move |s| s.due(&scope, &cards)).await?
        };
        let mut due = due.into_iter().peekable();
        while due.peek().is_some() {
            let batch: Vec<Due> = due.by_ref().take(BATCH).collect();
            let items: Vec<Item> = batch
                .iter()
                .map(|d| Item {
                    copy_keys: cards[d.card].keys.clone(),
                    status: d.status.as_str().to_ascii_uppercase(),
                    at: iso(d.at),
                    epic_cover: d.epic_cover.clone(),
                })
                .collect();
            let results = loop {
                match client.push_statuses(&items).await {
                    Ok(results) => break results,
                    Err(ApiError::RateLimited { retry_after }) => {
                        tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(BUSY_WAIT)))
                            .await;
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            let (scope, cards) = (scope.to_string(), Arc::clone(cards));
            self.run(move |s| s.record(&scope, &cards, &batch, results))
                .await?;
        }
        Ok(())
    }

    fn record(
        &self,
        scope: &str,
        cards: &[Card],
        batch: &[Due],
        results: Vec<ItemResult>,
    ) -> Result<(), Msg> {
        let conn = self.conn()?;
        let agreed = rows(&conn, scope)?;
        for (due, result) in batch.iter().zip(results) {
            let card = &cards[due.card];
            let before = agreed.get(&card.key);
            let (game_id, separate) = match result {
                ItemResult::Done(taken) => (Some(taken.game_id), taken.separate),
                ItemResult::Failed { error } => match error.code.as_str() {
                    "rate_limited" => {
                        let wait = Duration::from_secs(error.retry_after.unwrap_or(BUSY_WAIT));
                        self.held
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(card.key.clone(), Instant::now() + wait);
                        continue;
                    }
                    // Recorded as sent, so it waits for the card to change instead of failing every run.
                    "invalid_input" => {
                        tracing::warn!(card = card.key, "Game Journal refused a status");
                        (
                            before.and_then(|r| r.game_id.clone()),
                            before.map(|r| r.separate.clone()).unwrap_or_default(),
                        )
                    }
                    code => {
                        tracing::warn!(card = card.key, code, "Game Journal didn't take a status");
                        continue;
                    }
                },
            };
            save_row(
                &conn,
                scope,
                &card.key,
                &Row {
                    keys: Some(card.keys.clone()),
                    status: due.status,
                    at: due.at,
                    game_id,
                    separate,
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
