//! Play status sync with Game Journal (`.superpowers/2026-11-30-gamejournal-sync.md`, "Statuses"). Each sync reads
//! Game Journal's status feed into `gj_status_remote` (its latest status per copy key), gives every card Game
//! Journal's status where that is as new or newer, then sends every card whose status or copy keys changed since
//! the two last agreed (`gj_status_sync`). Game Journal keeps the stored status on a tie and compares milliseconds,
//! so Guild takes its status whenever its time is not older; Guild's own times are whole seconds.
//!
//! Everything is kept per account (`scope`: the server and the user id). Whatever applies an answer runs under the
//! session's `life` lock for the generation that sent the request, so nothing lands after a log-out.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Url;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::client::{ApiError, Client, ItemResult, Separate, StatusPage};
use super::{Credential, CredentialStore, Session, key, profile_key};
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

/// The session's status sync state that lives only while Guild runs.
#[derive(Default)]
pub struct Memory {
    wake: tokio::sync::Notify,
    /// Cards Game Journal asked to wait (a per-item `rate_limited`), by account and card, until when.
    held: Mutex<HashMap<(String, String), Instant>>,
    /// Sends Game Journal refused (`invalid_input`) since Guild started; one is tried again once its card changes or
    /// after a restart, since a refusal can come from a clock that was off.
    refused: Mutex<HashSet<String>>,
    /// The generation + 1 whose keyring read held no log-in; 0 when not known.
    absent: AtomicU64,
    /// The last complete sync's time, by generation.
    synced: Mutex<Option<(u64, i64)>>,
}

fn feed_key() -> String {
    key("gamejournal_statuses")
}

/// The feed's position and when a sync last completed, for one account.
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
    db::set_setting(conn, &feed_key(), Some(&json(feed)))
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("plain data serializes")
}

/// What Guild and Game Journal last agreed on for a card.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The copy keys Game Journal last took as this card; `None` when the card only ever took Game Journal's status
    /// and its keys aren't grouped there yet.
    keys: Option<Vec<String>>,
    status: PlayStatus,
    at: i64,
    game_id: Option<String>,
    separate: Vec<Separate>,
}

fn row_from(r: &rusqlite::Row) -> rusqlite::Result<(String, Option<Row>)> {
    let card: String = r.get(0)?;
    let status: String = r.get(2)?;
    let row = local_status(&status).map(|status| Row {
        keys: r
            .get::<_, Option<String>>(1)
            .ok()
            .flatten()
            .and_then(|k| serde_json::from_str(&k).ok()),
        status,
        at: r.get(3).unwrap_or_default(),
        game_id: r.get(4).ok().flatten(),
        separate: r
            .get::<_, Option<String>>(5)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
    });
    Ok((card, row))
}

const ROW_COLUMNS: &str = "card, keys, status, at, game_id, separate";

fn rows(conn: &Connection, scope: &str) -> Result<HashMap<String, Row>, Error> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ROW_COLUMNS} FROM gj_status_sync WHERE scope = ?1"
    ))?;
    let rows = stmt.query_map([scope], row_from)?;
    let mut out = HashMap::new();
    for row in rows {
        if let (card, Some(row)) = row? {
            out.insert(card, row);
        }
    }
    Ok(out)
}

/// Saves the card's row; rows its other copies had as cards of their own go, so a copy that later leaves the card
/// is sent again as its own.
fn save_row(conn: &Connection, scope: &str, card: &Card, row: &Row) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO gj_status_sync (scope, card, keys, status, at, game_id, separate)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(scope, card) DO UPDATE SET keys = excluded.keys, status = excluded.status,
             at = excluded.at, game_id = excluded.game_id, separate = excluded.separate",
        params![
            scope,
            card.key,
            row.keys.as_ref().map(json),
            row.status.as_str(),
            row.at,
            row.game_id,
            (!row.separate.is_empty()).then(|| json(&row.separate)),
        ],
    )?;
    for other in card.keys.iter().filter(|k| **k != card.key) {
        conn.execute(
            "DELETE FROM gj_status_sync WHERE scope = ?1 AND card = ?2",
            [scope, other],
        )?;
    }
    Ok(())
}

/// Game Journal's latest status for a copy key: its game's, at the time Game Journal stored it.
#[derive(Debug, Clone, PartialEq)]
struct Remote {
    game_id: String,
    status: PlayStatus,
    at_ms: i64,
}

fn remotes(conn: &Connection, scope: &str) -> Result<HashMap<String, Remote>, Error> {
    let mut stmt =
        conn.prepare("SELECT key, game_id, status, at_ms FROM gj_status_remote WHERE scope = ?1")?;
    let rows = stmt.query_map([scope], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (key, game_id, status, at_ms) = row?;
        if let Some(status) = local_status(&status) {
            out.insert(
                key,
                Remote {
                    game_id,
                    status,
                    at_ms,
                },
            );
        }
    }
    Ok(out)
}

/// Stores a game's status under its copy keys, which replace the keys it had.
fn remember(conn: &Connection, scope: &str, remote: &Remote, keys: &[String]) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM gj_status_remote WHERE scope = ?1 AND game_id = ?2",
        [scope, &remote.game_id],
    )?;
    for key in keys {
        conn.execute(
            "INSERT INTO gj_status_remote (scope, key, game_id, status, at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(scope, key) DO UPDATE SET game_id = excluded.game_id, status = excluded.status,
                 at_ms = excluded.at_ms",
            params![
                scope,
                key,
                remote.game_id,
                remote.status.as_str(),
                remote.at_ms
            ],
        )?;
    }
    Ok(())
}

fn local_status(name: &str) -> Option<PlayStatus> {
    serde_json::from_value(serde_json::Value::String(name.to_ascii_lowercase())).ok()
}

fn millis(at: &str) -> Option<i64> {
    Some(at.parse::<jiff::Timestamp>().ok()?.as_millisecond())
}

fn iso(at: i64) -> String {
    jiff::Timestamp::from_second(at)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

/// The card's status: the one set last across its copies, a tie going to the smallest key (`view::newest_status`).
fn newest(rows: Vec<(&str, PlayStatus, i64)>) -> Option<(PlayStatus, i64)> {
    rows.into_iter()
        .min_by_key(|&(k, _, at)| (Reverse(at), k))
        .map(|(_, s, at)| (s, at))
}

/// Game Journal's newest status among the card's copies.
fn remote_for<'a>(card: &Card, remote: &'a HashMap<String, Remote>) -> Option<&'a Remote> {
    card.keys
        .iter()
        .filter_map(|k| remote.get(k))
        .min_by_key(|r| (Reverse(r.at_ms), &r.game_id))
}

/// Game Journal holds the card as it is: every copy on one game, and no other card's copy on that game.
fn grouped(
    card: &Card,
    remote: &HashMap<String, Remote>,
    owners: &HashMap<&str, &str>,
    games: &HashMap<&str, Vec<&str>>,
) -> bool {
    let mut of = card
        .keys
        .iter()
        .map(|k| remote.get(k).map(|r| r.game_id.as_str()));
    let Some(Some(game)) = of.next() else {
        return false;
    };
    of.all(|g| g == Some(game))
        && games[game]
            .iter()
            .all(|k| owners.get(k).is_none_or(|&owner| owner == card.key))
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

fn refusal(scope: &str, card: &Card, status: PlayStatus, at: i64) -> String {
    format!("{scope}\n{}\n{}:{at}", card.keys.join(" "), status.as_str())
}

/// One sync's account and cards.
struct Pass {
    generation: u64,
    scope: String,
    cards: Vec<Card>,
}

/// How a push went, for the log and "Synced".
#[derive(Default)]
struct Pushed {
    /// Cards whose local status took Game Journal's answer.
    changed: usize,
    refused: usize,
    /// Cards left for later: Game Journal asked to wait, or failed on them.
    left: usize,
}

/// Why a sync stopped early.
#[derive(Debug)]
enum Stop {
    Api(ApiError),
    Db(Msg),
    /// Logged out or in again meanwhile.
    Stale,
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

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Db(e.into())
    }
}

impl<S: CredentialStore> Session<S> {
    /// Asks for a status sync soon (`woken`).
    pub fn wake_statuses(&self) {
        self.statuses.wake.notify_one();
    }

    /// Returns once `wake_statuses` was called, also when that was before this waited.
    pub async fn woken(&self) {
        self.statuses.wake.notified().await;
    }

    /// Nothing to sync, known without the keyring: no profile for this build (none until `GET /me` answered for a
    /// log-in), or the keyring held no log-in for the current generation.
    pub fn known_logged_out(&self) -> bool {
        let generation = self.generation.load(Ordering::SeqCst);
        self.statuses.absent.load(Ordering::SeqCst) == generation + 1
            || self
                .conn()
                .ok()
                .and_then(|conn| db::setting(&conn, &profile_key()).ok())
                .flatten()
                .is_none()
    }

    /// The account the status sync state belongs to: the server and the user id from `GET /me`.
    fn scope(&self, credential: &Credential) -> Option<String> {
        Some(format!(
            "{} {}",
            credential.origin,
            self.profile(credential)?.id
        ))
    }

    /// When the status sync last completed for this log-in.
    pub fn statuses_synced(&self, credential: &Credential) -> Option<i64> {
        let scope = self.scope(credential)?;
        feed(&self.conn().ok()?, &scope).ok()?.synced
    }

    /// When a sync completed since Guild started, for the current log-in. Reads neither keyring nor disk.
    pub fn synced_lately(&self) -> Option<i64> {
        let generation = self.generation.load(Ordering::SeqCst);
        let synced = self
            .statuses
            .synced
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        synced.filter(|(g, _)| *g == generation).map(|(_, at)| at)
    }

    fn current(&self, generation: u64) -> Result<(), Stop> {
        if self.generation.load(Ordering::SeqCst) == generation {
            Ok(())
        } else {
            Err(Stop::Stale)
        }
    }

    /// Runs `f` in one write transaction, only while `generation` is still the session's: holding `life` keeps a
    /// log-out from landing in between.
    fn apply<T>(
        &self,
        generation: u64,
        f: impl FnOnce(&Transaction) -> Result<T, Error>,
    ) -> Result<T, Stop> {
        let life = self.life();
        if *life != generation {
            return Err(Stop::Stale);
        }
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Error::from)?;
        let out = f(&tx)?;
        tx.commit().map_err(Error::from)?;
        drop(life);
        Ok(out)
    }

    /// One status sync while logged in. Quiet: a failure is logged and ends the run, and a 401 logs out. Returns how
    /// many cards' local status changed.
    pub async fn sync_statuses(self: &Arc<Self>, cards: Vec<Card>) -> usize {
        let (generation, credential) = self.run(Self::snapshot).await;
        let credential = match credential {
            Ok(Some(c)) => c,
            Ok(None) => {
                self.statuses.absent.store(generation + 1, Ordering::SeqCst);
                return 0;
            }
            Err(e) => {
                tracing::warn!("reading the Game Journal log-in: {e}");
                return 0;
            }
        };
        let scope = {
            let c = credential.clone();
            // No profile for this log-in yet: Settings' `GET /me` brings it.
            let Some(scope) = self.run(move |s| s.scope(&c)).await else {
                return 0;
            };
            scope
        };
        let client = match Client::new(&credential.origin, Some(credential.token)) {
            Ok(client) => client,
            Err(e) => {
                tracing::warn!("Game Journal client: {e}");
                return 0;
            }
        };
        let cards = cards
            .into_iter()
            .filter_map(|mut c| {
                c.keys.retain(|k| !k.starts_with("custom-"));
                (!c.keys.is_empty()).then_some(c)
            })
            .collect();
        let pass = Arc::new(Pass {
            generation,
            scope,
            cards,
        });
        let taken = match self.pull(&pass, &client).await {
            Ok(()) => {
                let p = Arc::clone(&pass);
                self.run(move |s| s.apply(p.generation, |tx| take(tx, &p)))
                    .await
            }
            Err(stop) => Err(stop),
        };
        let taken = match taken {
            Ok(taken) => taken,
            Err(stop) => {
                self.stopped_sync(generation, stop).await;
                return 0;
            }
        };
        let mut pushed = Pushed::default();
        let result = self.push(&pass, &client, &mut pushed).await;
        if pushed.refused > 0 {
            tracing::warn!(
                count = pushed.refused,
                "Game Journal refused play statuses; each is tried again once its game changes or after a restart"
            );
        }
        match result {
            Ok(()) if pushed.left == 0 => {
                let now = crate::library::unix_now();
                let p = Arc::clone(&pass);
                let saved = self
                    .run(move |s| {
                        s.apply(p.generation, |tx| {
                            let mut f = feed(tx, &p.scope)?;
                            f.synced = Some(now);
                            save_feed(tx, &f)
                        })
                    })
                    .await;
                match saved {
                    Ok(()) => {
                        *self
                            .statuses
                            .synced
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some((generation, now));
                    }
                    Err(stop) => self.stopped_sync(generation, stop).await,
                }
            }
            Ok(()) => {}
            Err(stop) => self.stopped_sync(generation, stop).await,
        }
        taken + pushed.changed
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
            Stop::Stale => tracing::info!("Game Journal status sync stopped: logged out meanwhile"),
        }
    }

    /// Reads the feed from the stored cursor to its end, storing each page with its cursor in one transaction.
    async fn pull(self: &Arc<Self>, pass: &Arc<Pass>, client: &Client) -> Result<(), Stop> {
        let mut since = {
            let scope = pass.scope.clone();
            self.run(move |s| Ok::<_, Msg>(feed(&s.conn()?, &scope)?))
                .await?
                .cursor
        };
        let mut restarted = false;
        loop {
            self.current(pass.generation)?;
            match client.statuses(since.as_deref()).await {
                Ok(page) => {
                    let (more, next) = (page.has_more, page.cursor.clone());
                    let fresh = since.is_none();
                    let p = Arc::clone(pass);
                    self.run(move |s| s.apply(p.generation, |tx| store(tx, &p.scope, fresh, page)))
                        .await?;
                    if !more {
                        return Ok(());
                    }
                    since = Some(next);
                }
                // A cursor the server can't continue (or no longer reads as this feed's): read everything again, once.
                Err(ApiError::CursorExpired | ApiError::InvalidInput)
                    if since.is_some() && !restarted =>
                {
                    tracing::info!("the Game Journal status feed starts over");
                    restarted = true;
                    since = None;
                }
                Err(ApiError::RateLimited { retry_after }) => {
                    tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(BUSY_WAIT))).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// The cards whose status or copy keys differ from what was last agreed, skipping those Game Journal asked to wait
    /// for and sends it refused. Counts the ones held back in `pushed.left`.
    fn due(&self, pass: &Pass, pushed: &mut Pushed) -> Result<Vec<Due>, Msg> {
        let conn = self.conn()?;
        let statuses = db::lists(&conn)?.status;
        let agreed = rows(&conn, &pass.scope)?;
        let now = Instant::now();
        let mut held = self.statuses.held.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|_, until| *until > now);
        let refused = self
            .statuses
            .refused
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut due = Vec::new();
        for (i, card) in pass.cards.iter().enumerate() {
            let Some((status, at)) = newest(
                card.keys
                    .iter()
                    .filter_map(|k| statuses.get(k).map(|&(s, at)| (k.as_str(), s, at)))
                    .collect(),
            ) else {
                continue;
            };
            let row = agreed.get(&card.key);
            if row.is_some_and(|r| {
                r.keys.as_ref() == Some(&card.keys) && (r.status, r.at) == (status, at)
            }) || refused.contains(&refusal(&pass.scope, card, status, at))
            {
                continue;
            }
            if held.contains_key(&(pass.scope.clone(), card.key.clone())) {
                pushed.left += 1;
                continue;
            }
            let first = row.is_none_or(|r| r.keys.is_none());
            let epic_only = matches!(card.keys.as_slice(), [k] if k.starts_with("epic-"));
            due.push(Due {
                card: i,
                status,
                at,
                epic_cover: (first && epic_only)
                    .then(|| card.epic_cover.as_deref().and_then(epic_cover))
                    .flatten(),
            });
        }
        Ok(due)
    }

    /// Sends the changed cards, at most `BATCH` a request and one request at a time, and applies each batch's answers
    /// in one transaction.
    async fn push(
        self: &Arc<Self>,
        pass: &Arc<Pass>,
        client: &Client,
        pushed: &mut Pushed,
    ) -> Result<(), Stop> {
        let (due, left) = {
            let p = Arc::clone(pass);
            self.run(move |s| {
                let mut pushed = Pushed::default();
                s.due(&p, &mut pushed).map(|due| (due, pushed.left))
            })
            .await?
        };
        pushed.left += left;
        let mut due = due.into_iter().peekable();
        while due.peek().is_some() {
            let batch: Vec<Due> = due.by_ref().take(BATCH).collect();
            let items: Vec<Item> = batch
                .iter()
                .map(|d| Item {
                    copy_keys: pass.cards[d.card].keys.clone(),
                    status: d.status.as_str().to_ascii_uppercase(),
                    at: iso(d.at),
                    epic_cover: d.epic_cover.clone(),
                })
                .collect();
            let results = loop {
                self.current(pass.generation)?;
                match client.push_statuses(&items).await {
                    Ok(results) => break results,
                    Err(ApiError::RateLimited { retry_after }) => {
                        tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or(BUSY_WAIT)))
                            .await;
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            let p = Arc::clone(pass);
            let answered = self
                .run(move |s| s.apply(p.generation, |tx| s.answered(tx, &p, &batch, results)))
                .await?;
            pushed.changed += answered.changed;
            pushed.refused += answered.refused;
            pushed.left += answered.left;
        }
        Ok(())
    }

    /// Records Game Journal's answers. Where its status won over the one sent (newer, a tie, or the time clamped to
    /// its clock), the card takes it, unless the owner changed the card meanwhile.
    fn answered(
        &self,
        tx: &Transaction,
        pass: &Pass,
        batch: &[Due],
        results: Vec<ItemResult>,
    ) -> Result<Pushed, Error> {
        let mut out = Pushed::default();
        for (due, result) in batch.iter().zip(results) {
            let card = &pass.cards[due.card];
            let taken = match result {
                ItemResult::Done(taken) => taken,
                ItemResult::Failed { error } => {
                    match error.code.as_str() {
                        "rate_limited" => {
                            let wait = Duration::from_secs(error.retry_after.unwrap_or(BUSY_WAIT));
                            self.statuses
                                .held
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(
                                    (pass.scope.clone(), card.key.clone()),
                                    Instant::now() + wait,
                                );
                            out.left += 1;
                        }
                        "invalid_input" => {
                            self.statuses
                                .refused
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(refusal(&pass.scope, card, due.status, due.at));
                            out.refused += 1;
                        }
                        code => {
                            tracing::warn!(
                                card = card.key,
                                code,
                                "Game Journal didn't take a status"
                            );
                            out.left += 1;
                        }
                    }
                    continue;
                }
            };
            let (Some(status), Some(at_ms)) = (local_status(&taken.status), millis(&taken.at))
            else {
                tracing::warn!(card = card.key, "an unreadable Game Journal answer");
                out.left += 1;
                continue;
            };
            let winner = (status, at_ms.div_euclid(1000));
            let local = newest(db::statuses(tx, &card.keys)?);
            if winner != (due.status, due.at) && local == Some((due.status, due.at)) {
                db::write_status(tx, &card.keys, winner.0, winner.1)?;
                out.changed += 1;
            }
            let remote = Remote {
                game_id: taken.game_id.clone(),
                status,
                at_ms,
            };
            remember(tx, &pass.scope, &remote, &taken.copy_keys)?;
            save_row(
                tx,
                &pass.scope,
                card,
                &Row {
                    keys: Some(card.keys.clone()),
                    status: winner.0,
                    at: winner.1,
                    game_id: Some(taken.game_id),
                    separate: taken.separate,
                },
            )?;
        }
        Ok(out)
    }
}

/// Stores a feed page and its cursor. The first page of a full read replaces what was known.
fn store(tx: &Transaction, scope: &str, fresh: bool, page: StatusPage) -> Result<(), Error> {
    if fresh {
        tx.execute("DELETE FROM gj_status_remote WHERE scope = ?1", [scope])?;
    }
    for row in page.statuses {
        let (Some(status), Some(at_ms)) = (local_status(&row.status), millis(&row.at)) else {
            tracing::warn!(
                game = row.game_id,
                "skipping an unreadable Game Journal status"
            );
            continue;
        };
        let remote = Remote {
            game_id: row.game_id,
            status,
            at_ms,
        };
        remember(tx, scope, &remote, &row.copy_keys)?;
    }
    let mut f = feed(tx, scope)?;
    f.cursor = Some(page.cursor);
    save_feed(tx, &f)
}

/// Gives each card Game Journal's newest status for its copies where that isn't older than the local one (a tie goes
/// to Game Journal, as on the server), and records it as agreed. Returns how many cards changed.
fn take(tx: &Transaction, pass: &Pass) -> Result<usize, Error> {
    let remote = remotes(tx, &pass.scope)?;
    let agreed = rows(tx, &pass.scope)?;
    let owners: HashMap<&str, &str> = pass
        .cards
        .iter()
        .flat_map(|c| c.keys.iter().map(|k| (k.as_str(), c.key.as_str())))
        .collect();
    let mut games: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, r) in &remote {
        games.entry(&r.game_id).or_default().push(key);
    }
    let mut taken = 0;
    for card in &pass.cards {
        let Some(r) = remote_for(card, &remote) else {
            continue;
        };
        let local = newest(db::statuses(tx, &card.keys)?);
        if local.is_some_and(|(_, at)| r.at_ms < at * 1000) {
            continue;
        }
        let theirs = (r.status, r.at_ms.div_euclid(1000));
        if local != Some(theirs) {
            db::write_status(tx, &card.keys, theirs.0, theirs.1)?;
            taken += 1;
        }
        let before = agreed.get(&card.key);
        let row = Row {
            // Not grouped there yet: the next push sends the card's keys.
            keys: before
                .and_then(|b| b.keys.clone())
                .or_else(|| grouped(card, &remote, &owners, &games).then(|| card.keys.clone())),
            status: theirs.0,
            at: theirs.1,
            game_id: before
                .and_then(|b| b.game_id.clone())
                .or_else(|| Some(r.game_id.clone())),
            separate: before.map(|b| b.separate.clone()).unwrap_or_default(),
        };
        if before != Some(&row) {
            save_row(tx, &pass.scope, card, &row)?;
        }
    }
    Ok(taken)
}

/// One card's row, for tests.
#[cfg(test)]
fn row_of(conn: &Connection, scope: &str, card: &str) -> Option<Row> {
    use rusqlite::OptionalExtension;
    conn.query_row(
        &format!("SELECT {ROW_COLUMNS} FROM gj_status_sync WHERE scope = ?1 AND card = ?2"),
        [scope, card],
        row_from,
    )
    .optional()
    .unwrap()
    .and_then(|(_, row)| row)
}

#[cfg(test)]
mod tests;
