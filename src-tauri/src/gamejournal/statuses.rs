//! Play status sync with Game Journal (`.superpowers/2026-11-30-gamejournal-sync.md`, "Statuses"). Each sync reads
//! Game Journal's status feed into `gj_status_remote` (each game's status and copy keys), gives every card Game
//! Journal's status where that is as new or newer (`adopt`), then sends what Game Journal hasn't got yet: a card's
//! new status, an observation an adopted status replaced before it went up, or a card whose copy keys changed. Game
//! Journal keeps the stored status on a tie and compares milliseconds, so Guild takes its status whenever its time is
//! not older; Guild's own times are whole seconds, and a status is identified by the time it was first sent.
//!
//! Game Journal links a card's other keys to its target's game only when they aren't linked yet, and never moves a
//! link: a key it shows on another game is settled there. Statuses written here from one account are never sent to
//! another (`gj_status_origin`).
//!
//! The same pass syncs each card's score (`scores`).
//!
//! Everything is kept per account (`scope`: the build, the server and the user id). Whatever applies an answer runs
//! under the session's `life` lock for the generation that sent the request, so nothing lands after a log-out.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Url;
use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::client::{ApiError, Client, ItemResult, Separate, StatusPage};
use super::{Credential, CredentialStore, NS, Session, key, profile_key, writing};
use crate::cache::db;
use crate::library::Error;
use crate::msg::Msg;
use crate::view::{PlayStatus, parse_status};

/// Items per `POST`, the server's limit.
const BATCH: usize = 500;
/// Seconds to wait on a 429 that doesn't say how long, and the most any `Retry-After` is waited.
pub(super) const BUSY_WAIT: u64 = 60;
const MAX_WAIT: u64 = 300;

/// A library card as Game Journal sees it.
pub struct Card {
    /// The entry's key: the Steam copy's when merged.
    pub key: String,
    /// Every copy's key, the Steam copy's first.
    pub keys: Vec<String>,
    /// The Epic copy's cover (`DieselGameBoxTall`), sent with an Epic-only card's first push.
    pub epic_cover: Option<String>,
}

/// Whether the card with this key still has these copy keys.
pub type Still = Arc<dyn Fn(&str, &[String]) -> bool + Send + Sync>;

/// The session's status sync state that lives only while Guild runs.
#[derive(Default)]
pub struct Memory {
    wake: tokio::sync::Notify,
    /// The log-in changed (`Session::bump`): a sync waiting on a rate limit stops.
    changed: tokio::sync::Notify,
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

impl Memory {
    pub(super) fn ended(&self) {
        self.changed.notify_waiters();
    }
}

fn feed_key() -> String {
    key("gamejournal_statuses")
}

/// The feed's position and when a sync last completed, for one account. `rating`: the cursor is from reads with
/// scores; one from before skipped games with only a score, so the feed is read in full once.
#[derive(Serialize, Deserialize, Default)]
struct Feed {
    scope: String,
    cursor: Option<String>,
    synced: Option<i64>,
    #[serde(default)]
    rating: bool,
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

type Observation = (PlayStatus, i64);

fn observation(value: Option<String>) -> Option<Observation> {
    parse_status(&value?)
}

fn spelled((status, at): Observation) -> String {
    format!("{}:{at}", status.as_str())
}

/// What Guild and Game Journal last agreed on for a card.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The copy keys Game Journal last took as this card; `None` until it did, or once another card's push moved
    /// one of them.
    keys: Option<Vec<String>>,
    /// Game Journal's status for the card, as shown here.
    status: PlayStatus,
    at: i64,
    /// The observation Game Journal last acknowledged, sent again as it was when only the keys change, so the server
    /// sees the same observation.
    sent: Option<Observation>,
    /// A local observation an adopted status replaced before it went up; sent next, as history.
    pending: Option<Observation>,
    game_id: Option<String>,
    separate: Vec<Separate>,
}

const ROW_COLUMNS: &str = "card, keys, status, at, sent, pending, game_id, separate";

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
        sent: observation(r.get(4).ok().flatten()),
        pending: observation(r.get(5).ok().flatten()),
        game_id: r.get(6).ok().flatten(),
        separate: r
            .get::<_, Option<String>>(7)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
    });
    Ok((card, row))
}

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

fn row_of(conn: &Connection, scope: &str, card: &str) -> Result<Option<Row>, Error> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            &format!("SELECT {ROW_COLUMNS} FROM gj_status_sync WHERE scope = ?1 AND card = ?2"),
            [scope, card],
            row_from,
        )
        .optional()?
        .and_then(|(_, row)| row))
}

/// Saves the card's row; rows its other copies had as cards of their own go, so a copy that later leaves the card
/// is sent again as its own.
fn save_row(conn: &Connection, scope: &str, card: &Card, row: &Row) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO gj_status_sync (scope, card, keys, status, at, sent, pending, game_id, separate)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(scope, card) DO UPDATE SET keys = excluded.keys, status = excluded.status,
             at = excluded.at, sent = excluded.sent, pending = excluded.pending, game_id = excluded.game_id,
             separate = excluded.separate",
        params![
            scope,
            card.key,
            row.keys.as_ref().map(json),
            row.status.as_str(),
            row.at,
            row.sent.map(spelled),
            row.pending.map(spelled),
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

/// A game on Game Journal: its status, at the time it stored it, and its copy keys as the owner sees them.
#[derive(Debug, Clone, PartialEq)]
struct Game {
    status: PlayStatus,
    at_ms: i64,
    keys: Vec<String>,
}

fn games(conn: &Connection, scope: &str) -> Result<HashMap<String, Game>, Error> {
    let mut stmt = conn.prepare(
        "SELECT game_id, key, status, at_ms FROM gj_status_remote WHERE scope = ?1 ORDER BY game_id, key",
    )?;
    let rows = stmt.query_map([scope], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out: HashMap<String, Game> = HashMap::new();
    for row in rows {
        let (game, key, status, at_ms) = row?;
        if let Some(status) = local_status(&status) {
            out.entry(game)
                .or_insert_with(|| Game {
                    status,
                    at_ms,
                    keys: Vec::new(),
                })
                .keys
                .push(key);
        }
    }
    Ok(out)
}

/// Stores a game's status and copy keys, replacing what was known of that game.
fn remember(
    conn: &Connection,
    scope: &str,
    game_id: &str,
    status: PlayStatus,
    at_ms: i64,
    keys: &[String],
) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM gj_status_remote WHERE scope = ?1 AND game_id = ?2",
        [scope, game_id],
    )?;
    for key in keys {
        conn.execute(
            "INSERT OR REPLACE INTO gj_status_remote (scope, game_id, key, status, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![scope, game_id, key, status.as_str(), at_ms],
        )?;
    }
    Ok(())
}

/// The account each copy key's local status came from, with that status, while it is still the one shown.
type Origins = HashMap<String, (String, Observation)>;

fn origins(conn: &Connection) -> Result<Origins, Error> {
    let mut stmt = conn.prepare("SELECT key, scope, status, at FROM gj_status_origin")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (key, scope, status, at) = row?;
        if let Some(status) = local_status(&status) {
            out.insert(key, (scope, (status, at)));
        }
    }
    Ok(out)
}

/// Writes a status from Game Journal to the card's copies, noting the account it came from.
fn write_from(
    conn: &Connection,
    scope: &str,
    card: &Card,
    (status, at): Observation,
) -> Result<(), Error> {
    db::write_status(conn, &card.keys, status, at)?;
    note_origin(conn, scope, card, (status, at))
}

fn note_origin(
    conn: &Connection,
    scope: &str,
    card: &Card,
    (status, at): Observation,
) -> Result<(), Error> {
    for key in &card.keys {
        conn.execute(
            "INSERT OR REPLACE INTO gj_status_origin (key, scope, status, at) VALUES (?1, ?2, ?3, ?4)",
            params![key, scope, status.as_str(), at],
        )?;
    }
    Ok(())
}

/// The card shows a status another account gave it, which this one must not get.
fn from_other(origins: &Origins, scope: &str, card: &Card, shown: Observation) -> bool {
    card.keys.iter().any(|k| {
        origins
            .get(k)
            .is_some_and(|(from, seen)| from != scope && *seen == shown)
    })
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
fn local(statuses: &HashMap<String, (PlayStatus, i64)>, card: &Card) -> Option<Observation> {
    card.keys
        .iter()
        .filter_map(|k| statuses.get(k).map(|&(s, at)| (k, s, at)))
        .min_by_key(|&(k, _, at)| (Reverse(at), k))
        .map(|(_, s, at)| (s, at))
}

/// Game Journal's games by copy key; a key can sit on two games until the older one's feed row comes again.
fn by_key(games: &HashMap<String, Game>) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, game) in games {
        for key in &game.keys {
            out.entry(key).or_default().push(id);
        }
    }
    out
}

/// Game Journal's newest status among the games holding the card's copies.
fn newest_game<'a>(
    card: &Card,
    games: &'a HashMap<String, Game>,
    keys: &HashMap<&str, Vec<&str>>,
) -> Option<(&'a str, &'a Game)> {
    card.keys
        .iter()
        .filter_map(|k| keys.get(k.as_str()))
        .flatten()
        .map(|id| games.get_key_value(*id).expect("indexed from games"))
        .min_by_key(|(id, g)| (Reverse(g.at_ms), *id))
        .map(|(id, g)| (id.as_str(), g))
}

/// Game Journal keeps an Epic cover only from its own CDN.
pub(super) fn epic_cover(url: &str) -> Option<String> {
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

/// A card to push: its index in the cards, and the observation sent.
struct Due {
    card: usize,
    sent: Observation,
    /// It is the row's `pending` observation.
    pending: bool,
    epic_cover: Option<String>,
}

fn refusal(scope: &str, card: &Card, (status, at): Observation) -> String {
    format!("{scope}\n{}\n{}:{at}", card.keys.join(" "), status.as_str())
}

/// One sync's account and cards.
pub(super) struct Pass {
    pub(super) generation: u64,
    pub(super) scope: String,
    pub(super) cards: Vec<Card>,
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
pub(super) enum Stop {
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

/// The cards Game Journal hasn't got as they are, and how many were held back (asked to wait, or refused). A card is a
/// candidate for its pending observation, a status made or taken here for this account, or a key Game Journal has on
/// no game yet that this PC hasn't sent; never for a status another account gave it.
fn due(memory: &Memory, conn: &Connection, pass: &Pass) -> Result<(Vec<Due>, usize), Error> {
    let statuses = db::lists(conn)?.status;
    let origins = origins(conn)?;
    let agreed = rows(conn, &pass.scope)?;
    let games = games(conn, &pass.scope)?;
    let on_a_game = by_key(&games);
    let now = Instant::now();
    let mut held = memory.held.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|_, until| *until > now);
    let refused = memory.refused.lock().unwrap_or_else(|e| e.into_inner());
    let (mut due, mut blocked) = (Vec::new(), 0);
    for (i, card) in pass.cards.iter().enumerate() {
        let Some(mine) = local(&statuses, card) else {
            continue;
        };
        let row = agreed.get(&card.key);
        let unlinked = card.keys.iter().any(|k| {
            !on_a_game.contains_key(k.as_str())
                && row.is_none_or(|r| r.keys.as_ref().is_none_or(|sent| !sent.contains(k)))
        });
        let (sent, pending) = match row {
            Some(Row {
                pending: Some(p), ..
            }) => (*p, true),
            Some(r) if mine == (r.status, r.at) && !unlinked => continue,
            _ if from_other(&origins, &pass.scope, card, mine) => continue,
            Some(r) if mine == (r.status, r.at) => (r.sent.unwrap_or(mine), false),
            _ => (mine, false),
        };
        if refused.contains(&refusal(&pass.scope, card, sent))
            || held.contains_key(&(pass.scope.clone(), card.key.clone()))
        {
            blocked += 1;
            continue;
        }
        let first = row.is_none_or(|r| r.sent.is_none());
        let epic_only = matches!(card.keys.as_slice(), [k] if k.starts_with("epic-"));
        due.push(Due {
            card: i,
            sent,
            pending,
            epic_cover: (first && epic_only)
                .then(|| card.epic_cover.as_deref().and_then(epic_cover))
                .flatten(),
        });
    }
    Ok((due, blocked))
}

impl<S: CredentialStore> Session<S> {
    /// Asks for a sync soon (`woken`).
    pub fn wake_sync(&self) {
        self.statuses.wake.notify_one();
    }

    /// Returns once `wake_sync` was called, also when that was before this waited.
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

    /// The account the status sync state belongs to: the build, the server and the user id from `GET /me`.
    pub(super) fn scope(&self, credential: &Credential) -> Option<String> {
        Some(format!(
            "{NS}|{} {}",
            credential.origin,
            self.profile(credential)?.id
        ))
    }

    /// The account logged in, as sync state names it; none when logged out or not yet known. Reads the keyring only
    /// while a profile is stored.
    pub fn active_scope(&self) -> Option<String> {
        if self.known_logged_out() {
            return None;
        }
        self.scope(&self.credential().ok()??)
    }

    /// When a sync last completed for this log-in.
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

    pub(super) fn current(&self, generation: u64) -> Result<(), Stop> {
        if self.generation.load(Ordering::SeqCst) == generation {
            Ok(())
        } else {
            Err(Stop::Stale)
        }
    }

    /// Waits out a rate limit (at most `MAX_WAIT`), ending at once when the log-in changes.
    pub(super) async fn hold_off(&self, generation: u64, seconds: Option<u64>) -> Result<(), Stop> {
        let changed = self.statuses.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        self.current(generation)?;
        let pause = Duration::from_secs(seconds.unwrap_or(BUSY_WAIT).min(MAX_WAIT));
        tokio::select! {
            () = tokio::time::sleep(pause) => self.current(generation),
            () = changed => Err(Stop::Stale),
        }
    }

    /// Runs `f` in one write transaction, only while `generation` is still the session's: holding `life` keeps a
    /// log-out from landing in between. `life` is let go while another writer holds the database.
    pub(super) fn apply<T>(
        &self,
        generation: u64,
        f: impl FnOnce(&Transaction) -> Result<T, Error>,
    ) -> Result<T, Stop> {
        let mut conn = self.conn()?;
        conn.busy_timeout(Duration::ZERO).map_err(Error::from)?;
        for attempt in 0.. {
            let life = self.life();
            if *life != generation {
                return Err(Stop::Stale);
            }
            match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
                Ok(tx) => {
                    let out = f(&tx)?;
                    tx.commit().map_err(Error::from)?;
                    return Ok(out);
                }
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == ErrorCode::DatabaseBusy && attempt < 100 =>
                {
                    drop(life);
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(Error::from(e).into()),
            }
        }
        unreachable!("the loop returns")
    }

    /// One sync while logged in: play statuses, then journal entries, then reviews (`writing`). Statuses go first, so a
    /// card's game and its copy keys are grouped on Game Journal before writing is created on it. `still` says whether
    /// a card (its key and copy keys) is still in the library as it was. Quiet: a failure is logged and ends the run,
    /// and a 401 logs out. Returns how many cards' local status changed, and whether a journal entry or review the
    /// Journal tab shows changed.
    pub async fn sync(self: &Arc<Self>, cards: Vec<Card>, still: Still) -> (usize, bool) {
        self.sync_feeds(cards, still, true).await
    }

    /// Play statuses only.
    #[cfg(test)]
    pub async fn sync_statuses(self: &Arc<Self>, cards: Vec<Card>, still: Still) -> usize {
        self.sync_feeds(cards, still, false).await.0
    }

    async fn sync_feeds(
        self: &Arc<Self>,
        cards: Vec<Card>,
        still: Still,
        writing: bool,
    ) -> (usize, bool) {
        let (generation, credential) = self.run(Self::snapshot).await;
        let credential = match credential {
            Ok(Some(c)) => c,
            Ok(None) => {
                self.statuses.absent.store(generation + 1, Ordering::SeqCst);
                return (0, false);
            }
            Err(e) => {
                tracing::warn!("reading the Game Journal log-in: {e}");
                return (0, false);
            }
        };
        let scope = {
            let c = credential.clone();
            // No profile for this log-in yet: `refresh` wakes the sync once it has one.
            let Some(scope) = self.run(move |s| s.scope(&c)).await else {
                return (0, false);
            };
            scope
        };
        let client = match Client::new(&credential.origin, Some(credential.token)) {
            Ok(client) => client,
            Err(e) => {
                tracing::warn!("Game Journal client: {e}");
                return (0, false);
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
        let mut pushed = Pushed::default();
        let mut tally = writing::Tally::default();
        let result = async {
            self.pull(&pass, &client).await?;
            let p = Arc::clone(&pass);
            pushed.changed += self
                .run(move |s| {
                    s.apply(p.generation, |tx| {
                        Ok(adopt(tx, &p)? + scores::adopt(tx, &p)?)
                    })
                })
                .await?;
            self.push(&pass, &client, &still, &mut pushed).await?;
            self.push_scores(&pass, &client, &still, &mut pushed)
                .await?;
            if writing {
                for kind in [writing::Kind::Journal, writing::Kind::Review] {
                    self.sync_writing(kind, &pass, &client, &still, &mut tally)
                        .await?;
                }
            }
            Ok::<_, Stop>(())
        }
        .await;
        if pushed.refused > 0 {
            tracing::warn!(
                count = pushed.refused,
                "Game Journal refused play statuses; each is tried again once its game changes or after a restart"
            );
        }
        match result {
            Ok(()) if pushed.left == 0 && pushed.refused == 0 && tally.left == 0 => {
                let now = crate::library::unix_now();
                let p = Arc::clone(&pass);
                // Complete only when nothing waits: no card or writing held back, and no edit made while the answers came.
                let saved = self
                    .run(move |s| {
                        s.apply(p.generation, |tx| {
                            let (due, blocked) = due(&s.statuses, tx, &p)?;
                            let (scores, held) = scores::due(&s.statuses, tx, &p)?;
                            let (send, settle) = match writing {
                                true => writing::waiting(tx, &p.scope)?,
                                false => (false, false),
                            };
                            if !due.is_empty()
                                || blocked > 0
                                || !scores.is_empty()
                                || held > 0
                                || send
                            {
                                return Ok(Some(false));
                            }
                            // A conflict waits for the owner, not for another pass.
                            if settle {
                                return Ok(None);
                            }
                            let mut f = feed(tx, &p.scope)?;
                            f.synced = Some(now);
                            save_feed(tx, &f).map(|()| Some(true))
                        })
                    })
                    .await;
                match saved {
                    Ok(None) => {}
                    Ok(Some(true)) => {
                        *self
                            .statuses
                            .synced
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some((generation, now));
                    }
                    Ok(Some(false)) => self.wake_sync(),
                    Err(stop) => self.stopped_sync(generation, stop).await,
                }
            }
            Ok(()) => {}
            Err(stop) => self.stopped_sync(generation, stop).await,
        }
        (pushed.changed, tally.shown)
    }

    pub(super) async fn stopped_sync(self: &Arc<Self>, generation: u64, stop: Stop) {
        match stop {
            Stop::Api(ApiError::Unauthorized) => {
                if let Err(e) = self.run(move |s| s.lose(generation)).await {
                    tracing::warn!("forgetting the Game Journal log-in: {e}");
                }
            }
            Stop::Api(e) => tracing::warn!("Game Journal sync: {e:?}"),
            Stop::Db(e) => tracing::warn!("Game Journal sync: {e}"),
            Stop::Stale => tracing::info!("Game Journal sync stopped: logged out meanwhile"),
        }
    }

    /// Reads the feed from the stored cursor to its end, storing each page with its cursor in one transaction.
    async fn pull(self: &Arc<Self>, pass: &Arc<Pass>, client: &Client) -> Result<(), Stop> {
        let mut since = {
            let scope = pass.scope.clone();
            let f = self
                .run(move |s| Ok::<_, Msg>(feed(&s.conn()?, &scope)?))
                .await?;
            f.cursor.filter(|_| f.rating)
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
                    self.hold_off(pass.generation, retry_after).await?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Sends the cards Game Journal hasn't got, at most `BATCH` a request and one request at a time, and applies each
    /// batch's answers in one transaction.
    async fn push(
        self: &Arc<Self>,
        pass: &Arc<Pass>,
        client: &Client,
        still: &Still,
        pushed: &mut Pushed,
    ) -> Result<(), Stop> {
        let (due, blocked) = {
            let p = Arc::clone(pass);
            self.run(move |s| Ok::<_, Msg>(due(&s.statuses, &s.conn()?, &p)?))
                .await?
        };
        pushed.left += blocked;
        let mut due = due.into_iter().peekable();
        while due.peek().is_some() {
            let mut batch: Vec<Due> = due.by_ref().take(BATCH).collect();
            // A twin lookup can regroup the library meanwhile: a card whose keys changed goes in the next sync.
            let before = batch.len();
            batch.retain(|d| {
                let card = &pass.cards[d.card];
                still(&card.key, &card.keys)
            });
            if batch.len() < before {
                pushed.left += before - batch.len();
                self.wake_sync();
            }
            if batch.is_empty() {
                continue;
            }
            let items: Vec<Item> = batch
                .iter()
                .map(|d| Item {
                    copy_keys: pass.cards[d.card].keys.clone(),
                    status: d.sent.0.as_str().to_ascii_uppercase(),
                    at: iso(d.sent.1),
                    epic_cover: d.epic_cover.clone(),
                })
                .collect();
            let results = loop {
                self.current(pass.generation)?;
                match client.push_statuses(&items).await {
                    Ok(results) => break results,
                    Err(ApiError::RateLimited { retry_after }) => {
                        self.hold_off(pass.generation, retry_after).await?;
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
        let statuses = db::lists(tx)?.status;
        let mut out = Pushed::default();
        for (due, result) in batch.iter().zip(results) {
            let card = &pass.cards[due.card];
            let taken = match result {
                ItemResult::Done(taken) => taken,
                ItemResult::Failed { error } => {
                    match error.code.as_str() {
                        "rate_limited" => {
                            let wait = error.retry_after.unwrap_or(BUSY_WAIT);
                            self.statuses
                                .held
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(
                                    (pass.scope.clone(), card.key.clone()),
                                    Instant::now() + Duration::from_secs(wait),
                                );
                            out.left += 1;
                        }
                        // History only: dropped, so it never holds back the card's later edits.
                        "invalid_input" if due.pending => {
                            tx.execute(
                                "UPDATE gj_status_sync SET pending = NULL WHERE scope = ?1 AND card = ?2",
                                [&pass.scope, &card.key],
                            )?;
                            out.refused += 1;
                        }
                        "invalid_input" => {
                            self.statuses
                                .refused
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(refusal(&pass.scope, card, due.sent));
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
            let (Some(status), Some(at_ms)) = (
                taken.status.as_deref().and_then(local_status),
                taken.at.as_deref().and_then(millis),
            ) else {
                tracing::warn!(card = card.key, "an unreadable Game Journal answer");
                out.left += 1;
                continue;
            };
            let winner = (status, at_ms.div_euclid(1000));
            if winner != due.sent && !due.pending && local(&statuses, card) == Some(due.sent) {
                write_from(tx, &pass.scope, card, winner)?;
                out.changed += 1;
            }
            let before = row_of(tx, &pass.scope, &card.key)?;
            remember(
                tx,
                &pass.scope,
                &taken.game_id,
                status,
                at_ms,
                &taken.copy_keys,
            )?;
            save_row(
                tx,
                &pass.scope,
                card,
                &Row {
                    keys: Some(card.keys.clone()),
                    status: winner.0,
                    at: winner.1,
                    sent: Some(due.sent),
                    pending: before.and_then(|b| b.pending).filter(|_| !due.pending),
                    game_id: Some(taken.game_id),
                    separate: taken.separate,
                },
            )?;
        }
        Ok(out)
    }
}

/// Stores a feed page and its cursor. The first page of a full read replaces what was known, and drops what this
/// build kept for other accounts: theirs is read in full again if they come back.
fn store(tx: &Transaction, scope: &str, fresh: bool, page: StatusPage) -> Result<(), Error> {
    if fresh {
        tx.execute("DELETE FROM gj_status_remote WHERE scope = ?1", [scope])?;
        let build = format!("{NS}|");
        scores::forget(tx, scope, &build)?;
        for table in ["gj_status_remote", "gj_status_sync"] {
            tx.execute(
                &format!(
                    "DELETE FROM {table} WHERE scope != ?1 AND substr(scope, 1, length(?2)) = ?2"
                ),
                [scope, &build],
            )?;
        }
    }
    for row in page.statuses {
        if let Some(rated_at) = &row.rated_at {
            match millis(rated_at) {
                Some(at_ms) => {
                    scores::remember(tx, scope, &row.game_id, row.rating, at_ms, &row.copy_keys)?
                }
                None => tracing::warn!(
                    game = row.game_id,
                    "skipping an unreadable Game Journal score"
                ),
            }
        }
        // A game with only a score has no status.
        if row.status.is_none() && row.at.is_none() {
            continue;
        }
        let (Some(status), Some(at_ms)) = (
            row.status.as_deref().and_then(local_status),
            row.at.as_deref().and_then(millis),
        ) else {
            tracing::warn!(
                game = row.game_id,
                "skipping an unreadable Game Journal status"
            );
            continue;
        };
        remember(tx, scope, &row.game_id, status, at_ms, &row.copy_keys)?;
    }
    let mut f = feed(tx, scope)?;
    f.cursor = Some(page.cursor);
    f.rating = true;
    save_feed(tx, &f)
}

/// Gives each card Game Journal's newest status for its copies where that isn't older than the local one (a tie goes
/// to Game Journal, as on the server). A local observation it replaces before that went up is kept as `pending` when
/// the status came from the card's own game; one from a game the card's key was kept apart on (`separate`) isn't, so
/// such an observation never reaches Game Journal's history. Returns how many cards changed.
fn adopt(tx: &Transaction, pass: &Pass) -> Result<usize, Error> {
    let games = games(tx, &pass.scope)?;
    let by_key = by_key(&games);
    let agreed = rows(tx, &pass.scope)?;
    let statuses = db::lists(tx)?.status;
    let origins = origins(tx)?;
    let mut adopted = 0;
    for card in &pass.cards {
        let Some((game_id, game)) = newest_game(card, &games, &by_key) else {
            continue;
        };
        let mine = local(&statuses, card);
        if mine.is_some_and(|(_, at)| game.at_ms < at * 1000) {
            continue;
        }
        let theirs = (game.status, game.at_ms.div_euclid(1000));
        let before = agreed.get(&card.key);
        let unsent = mine.filter(|&m| {
            m != theirs
                && game.keys.contains(&card.key)
                && !from_other(&origins, &pass.scope, card, m)
                && before.is_none_or(|r| m != (r.status, r.at) && Some(m) != r.sent)
        });
        if mine != Some(theirs) {
            write_from(tx, &pass.scope, card, theirs)?;
            adopted += 1;
        } else if card.keys.iter().any(|k| {
            origins
                .get(k)
                .is_some_and(|(from, seen)| from != &pass.scope || *seen != theirs)
        }) {
            // Equal on both sides, it is this account's status too, so its pushes aren't held back by another's.
            note_origin(tx, &pass.scope, card, theirs)?;
        }
        let mut row = before.cloned().unwrap_or_else(|| Row {
            keys: None,
            status: theirs.0,
            at: theirs.1,
            sent: None,
            pending: None,
            game_id: Some(game_id.to_string()),
            separate: Vec::new(),
        });
        (row.status, row.at) = theirs;
        row.pending = unsent.or(row.pending);
        if before != Some(&row) {
            save_row(tx, &pass.scope, card, &row)?;
        }
    }
    Ok(adopted)
}

mod scores;

#[cfg(test)]
mod tests;
