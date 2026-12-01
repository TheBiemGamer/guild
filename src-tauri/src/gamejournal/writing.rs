//! Journal entry and review sync with Game Journal (`.superpowers/2026-11-30-gamejournal-sync.md`, "Journal and
//! reviews"). After the statuses, each feed is read to its end into `journal_entries` or `reviews`, then the rows
//! written here go up one at a time. A row belongs to the account it was first sent to or pulled from (`scope`) and
//! is never sent to another; a row no account has seen goes to the one logged in.
//!
//! A write is stored in `sent` before it goes out and is sent again byte for byte until Game Journal answers it, so a
//! retry is never a new write, and a create whose answer was lost goes again before a later edit. A `409` keeps Game
//! Journal's record in `conflict` until the owner keeps one side (`resolve`); a pull never overwrites a row that has
//! something left to send. Pushes start only after the pull and its sweep finished, so no acknowledgement can land
//! during a sweep.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::{ApiError, Client, Record, Refusal};
use super::statuses::{BUSY_WAIT, Card, Pass, Still, Stop, epic_cover};
use super::{CredentialStore, Session, key};
use crate::cache::journal::{self, JournalEntry, Review};
use crate::library::Error;
use crate::msg::Msg;

/// Rounds one row may take in a pass: a lost create replayed, then the edit made after it, then a delete.
const ROUNDS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Journal,
    Review,
}

impl Kind {
    fn table(self) -> &'static str {
        match self {
            Self::Journal => "journal_entries",
            Self::Review => "reviews",
        }
    }

    fn feed(self) -> &'static str {
        match self {
            Self::Journal => "/api/v1/journal",
            Self::Review => "/api/v1/reviews",
        }
    }

    fn setting(self) -> String {
        key(match self {
            Self::Journal => "gamejournal_journal",
            Self::Review => "gamejournal_reviews",
        })
    }
}

/// Which side of a conflict the owner keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum KeepSide {
    ThisPc,
    GameJournal,
}

/// The writing sync's state that lives only while Guild runs.
#[derive(Default)]
pub struct Memory {
    /// Rows waiting out the account's new-game budget, by account and id, until when.
    held: Mutex<HashMap<(String, String), Instant>>,
    /// Writes Game Journal refused since Guild started; one is tried again once its row changes or after a restart.
    refused: Mutex<HashSet<String>>,
}

/// A feed's position for one account, and the full pull in progress, if any.
#[derive(Serialize, Deserialize, Default)]
struct Feed {
    scope: String,
    cursor: Option<String>,
    sweep: Option<Sweep>,
}

/// A full pull: the ids this account had synced when it began, and every id it and its catch-up returned. Kept with
/// the cursor, so an interrupted pull resumes.
#[derive(Serialize, Deserialize, Default)]
struct Sweep {
    baseline: BTreeSet<String>,
    seen: BTreeSet<String>,
    /// The full pull ended; the incremental pass after it runs.
    catching_up: bool,
}

/// Another account's feed reads as a fresh one.
fn feed(conn: &Connection, kind: Kind, scope: &str) -> Result<Feed, Error> {
    let stored = crate::cache::db::setting(conn, &kind.setting())?
        .and_then(|json| serde_json::from_str::<Feed>(&json).ok())
        .filter(|f| f.scope == scope);
    Ok(stored.unwrap_or_else(|| Feed {
        scope: scope.into(),
        ..Feed::default()
    }))
}

fn save_feed(conn: &Connection, kind: Kind, feed: &Feed) -> Result<(), Error> {
    let json = serde_json::to_string(feed).expect("plain data serializes");
    crate::cache::db::set_setting(conn, &kind.setting(), Some(&json))
}

/// A write as it went out, sent again unchanged until answered.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Sent {
    delete: bool,
    create: bool,
    /// The path with its query.
    path: String,
    body: Option<String>,
    /// What the row held when this was sent (`content`), to tell whether it changed since; null for a delete.
    content: Value,
}

/// A row as sync sees it.
struct Local {
    key: String,
    scope: Option<String>,
    revision: Option<i64>,
    dirty: bool,
    deleted: bool,
    sent: Option<Sent>,
    /// Game Journal's side of a conflict: its record, or none once it is gone for good.
    conflict: Option<Option<Record>>,
    edited_at: i64,
    written_at: i64,
    content: Value,
    version: i64,
}

impl Local {
    fn waiting(&self) -> bool {
        self.dirty || self.sent.is_some() || self.conflict.is_some()
    }
}

fn upper(s: &str) -> String {
    s.to_ascii_uppercase()
}

fn iso_ms(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

/// The fields Guild sends, as Game Journal names them. Fields Guild doesn't have are left out, so Game Journal keeps
/// them; a review's rating is one (the game's score syncs on its own).
fn entry_content(e: &JournalEntry) -> Value {
    let day = |s: i64| {
        jiff::Timestamp::from_second(s)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .strftime("%Y-%m-%d")
            .to_string()
    };
    json!({
        "title": e.title,
        "body": e.body,
        "playedAt": e.played_at.map(day),
        "durationMinutes": e.duration_minutes,
        "mood": e.mood,
        "spoilerLevel": upper(e.spoiler_level.as_str()),
        "visibility": upper(e.visibility.as_str()),
    })
}

fn review_content(r: &Review) -> Value {
    json!({
        "title": r.title,
        "body": r.body,
        "containsSpoilers": r.contains_spoilers,
        "visibility": upper(r.visibility.as_str()),
        "status": upper(r.status.as_str()),
    })
}

fn local(conn: &Connection, kind: Kind, id: &str) -> Result<Option<Local>, Error> {
    type Sync = (
        Option<String>,
        Option<i64>,
        bool,
        Option<String>,
        Option<String>,
        i64,
    );
    let sync: Option<Sync> = conn
        .query_row(
            &format!(
                "SELECT scope, revision, dirty, sent, conflict, version FROM {} WHERE id = ?1",
                kind.table()
            ),
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((scope, revision, dirty, sent, conflict, version)) = sync else {
        return Ok(None);
    };
    let (key, deleted, edited_at, written_at, content) = match kind {
        Kind::Journal => {
            let Some((key, e)) = journal::entry(conn, id)? else {
                return Ok(None);
            };
            let content = entry_content(&e);
            (key, e.deleted, e.edited_at, e.written_at, content)
        }
        Kind::Review => {
            let Some((key, r)) = journal::review(conn, id)? else {
                return Ok(None);
            };
            let content = review_content(&r);
            (key, r.deleted, r.edited_at, 0, content)
        }
    };
    Ok(Some(Local {
        key,
        scope,
        revision,
        dirty,
        deleted,
        sent: sent.and_then(|s| serde_json::from_str(&s).ok()),
        conflict: conflict.and_then(|c| serde_json::from_str(&c).ok()),
        edited_at,
        written_at,
        content,
        version,
    }))
}

fn store(
    conn: &Connection,
    kind: Kind,
    r: &Record,
    key: &str,
    scope: Option<&str>,
) -> Result<(), Error> {
    match kind {
        Kind::Journal => journal::store_entry(conn, r, key, scope),
        Kind::Review => journal::store_review(conn, r, key, scope),
    }
}

fn remove(conn: &Connection, kind: Kind, id: &str) -> Result<(), Error> {
    conn.execute(&format!("DELETE FROM {} WHERE id = ?1", kind.table()), [id])?;
    Ok(())
}

/// The local key for a record: the card's target key among its copy keys when Guild knows one, else the key the row
/// already has when it is among them, else the first.
fn key_for(keep: Option<&str>, keys: &[String], targets: &HashSet<&str>) -> Option<String> {
    keys.iter()
        .find(|k| targets.contains(k.as_str()))
        .or_else(|| keep.and_then(|k| keys.iter().find(|x| *x == k)))
        .or(keys.first())
        .cloned()
        .or_else(|| keep.map(str::to_owned))
}

/// Takes one pulled record, unless the row has something left to send or belongs to another account. A conflict's
/// Game Journal side follows the newest record. During a full pull (`full`) a lower revision is taken too: the server
/// may have been restored from a backup. True when a row the Journal tab reads changed.
fn take(
    conn: &Connection,
    kind: Kind,
    scope: &str,
    targets: &HashSet<&str>,
    r: &Record,
    full: bool,
) -> Result<bool, Error> {
    let l = local(conn, kind, &r.id)?;
    match l {
        None if r.deleted_at.is_some() => {}
        None => {
            if let Some(key) = key_for(None, &r.copy_keys, targets) {
                store(conn, kind, r, &key, Some(scope))?;
                return Ok(true);
            }
        }
        Some(l) if l.scope.as_deref().is_some_and(|s| s != scope) => {}
        Some(Local {
            conflict: Some(theirs),
            ..
        }) => {
            if theirs.is_none_or(|t| t.revision <= r.revision) {
                conn.execute(
                    &format!(
                        "UPDATE {} SET conflict = ?2, version = version + 1 WHERE id = ?1",
                        kind.table()
                    ),
                    params![r.id, json_of(&Some(r))],
                )?;
                return Ok(true);
            }
        }
        Some(l) if l.waiting() => {}
        Some(l) if !full && l.revision.is_some_and(|v| r.revision < v) => {}
        Some(_) if r.deleted_at.is_some() => {
            remove(conn, kind, &r.id)?;
            return Ok(true);
        }
        Some(l) => {
            let key = key_for(Some(&l.key), &r.copy_keys, targets).unwrap_or_else(|| l.key.clone());
            store(conn, kind, r, &key, Some(scope))?;
            let now = local(conn, kind, &r.id)?;
            return Ok(key != l.key || now.is_none_or(|now| now.version != l.version));
        }
    }
    Ok(false)
}

fn json_of(theirs: &Option<&Record>) -> String {
    serde_json::to_string(theirs).expect("a record serializes")
}

/// Ids this account has synced: the baseline of a full pull.
fn synced_ids(conn: &Connection, kind: Kind, scope: &str) -> Result<BTreeSet<String>, Error> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id FROM {} WHERE scope = ?1 AND revision IS NOT NULL",
        kind.table()
    ))?;
    let ids = stmt
        .query_map([scope], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Stores a feed page and its cursor in one transaction. Answers whether the feed (and a full pull's catch-up and
/// sweep) is done, and whether a row the Journal tab reads changed.
fn store_page(
    tx: &Transaction,
    kind: Kind,
    scope: &str,
    targets: &HashSet<&str>,
    page: super::client::RecordPage,
) -> Result<(bool, bool), Error> {
    let mut changed = false;
    let mut f = feed(tx, kind, scope)?;
    if f.cursor.is_none() {
        f.sweep = Some(Sweep {
            baseline: synced_ids(tx, kind, scope)?,
            ..Sweep::default()
        });
    }
    for r in &page.records {
        changed |= take(tx, kind, scope, targets, r, f.sweep.is_some())?;
        if let Some(sweep) = &mut f.sweep {
            sweep.seen.insert(r.id.clone());
        }
    }
    f.cursor = Some(page.cursor);
    let done = match (&mut f.sweep, page.has_more) {
        (_, true) => false,
        (Some(sweep), false) if !sweep.catching_up => {
            sweep.catching_up = true;
            false
        }
        (Some(sweep), false) => {
            // Gone from Game Journal: purged there, or kept only on games Guild has no key for.
            for id in sweep.baseline.difference(&sweep.seen) {
                changed |= 0 < tx.execute(
                    &format!(
                        "DELETE FROM {} WHERE id = ?1 AND scope = ?2 AND dirty = 0 AND sent IS NULL
                            AND conflict IS NULL",
                        kind.table()
                    ),
                    params![id, scope],
                )?;
            }
            f.sweep = None;
            true
        }
        (None, false) => true,
    };
    save_feed(tx, kind, &f)?;
    Ok((done, changed))
}

/// Rows this account has to send, edits before creates, so a review's create meets the card's synced review first.
fn candidates(conn: &Connection, kind: Kind, scope: &str) -> Result<Vec<String>, Error> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id FROM {} WHERE (dirty = 1 OR sent IS NOT NULL) AND conflict IS NULL
            AND (scope IS NULL OR scope = ?1) AND key NOT LIKE 'custom-%'
        ORDER BY revision IS NULL, edited_at",
        kind.table()
    ))?;
    let ids = stmt
        .query_map([scope], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Writing this account still has: rows to send, and conflicts the owner has to settle. Both keep "Synced" back; only
/// rows to send are worth another pass.
pub(super) fn waiting(conn: &Connection, scope: &str) -> Result<(bool, bool), Error> {
    let (mut send, mut settle) = (false, false);
    for kind in [Kind::Journal, Kind::Review] {
        let (s, c): (bool, bool) = conn.query_row(
            &format!(
                "SELECT
                    EXISTS (SELECT 1 FROM {0} WHERE (dirty = 1 OR sent IS NOT NULL) AND conflict IS NULL
                        AND (scope IS NULL OR scope = ?1) AND key NOT LIKE 'custom-%'),
                    EXISTS (SELECT 1 FROM {0} WHERE conflict IS NOT NULL
                        AND (scope IS NULL OR scope = ?1) AND key NOT LIKE 'custom-%')",
                kind.table()
            ),
            [scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        send |= s;
        settle |= c;
    }
    Ok((send, settle))
}

/// The card a row's key is on, as Game Journal sees it; a key on no card is sent alone. `custom-*` never syncs.
fn card_of(cards: &[Card], key: &str) -> Option<Card> {
    if key.starts_with("custom-") {
        return None;
    }
    Some(
        cards
            .iter()
            .find(|c| c.keys.iter().any(|k| k == key))
            .map(|c| Card {
                key: c.key.clone(),
                keys: c.keys.clone(),
                epic_cover: c.epic_cover.clone(),
            })
            .unwrap_or_else(|| Card {
                key: key.into(),
                keys: vec![key.into()],
                epic_cover: None,
            }),
    )
}

/// The write that brings Game Journal to the row: a create (no `baseRevision`), an edit or a delete.
fn build(kind: Kind, id: &str, l: &Local, card: &Card) -> Sent {
    let target = &card.keys[0];
    let create = l.revision.is_none();
    if l.deleted {
        let base = l.revision.unwrap_or(1);
        let edited = iso_ms(l.edited_at);
        let path = match kind {
            Kind::Journal => format!("/api/v1/journal/{id}?baseRevision={base}&editedAt={edited}"),
            Kind::Review => {
                format!("/api/v1/reviews/{target}?id={id}&baseRevision={base}&editedAt={edited}")
            }
        };
        return Sent {
            delete: true,
            create: false,
            path,
            body: None,
            content: Value::Null,
        };
    }
    let mut body = l.content.clone();
    body["editedAt"] = json!(iso_ms(l.edited_at));
    if let Some(base) = l.revision {
        body["baseRevision"] = json!(base);
    }
    let epic_only = matches!(card.keys.as_slice(), [k] if k.starts_with("epic-"));
    if let Some(cover) = card
        .epic_cover
        .as_deref()
        .and_then(epic_cover)
        .filter(|_| create && epic_only)
    {
        body["epicCover"] = json!(cover);
    }
    let path = match kind {
        Kind::Journal => {
            body["copyKeys"] = json!(card.keys);
            if create {
                body["writtenAt"] = json!(iso_ms(l.written_at));
            }
            format!("/api/v1/journal/{id}")
        }
        Kind::Review => {
            body["id"] = json!(id);
            format!("/api/v1/reviews/{target}")
        }
    };
    Sent {
        delete: false,
        create,
        path,
        body: Some(body.to_string()),
        content: l.content.clone(),
    }
}

fn refusal(scope: &str, id: &str, sent: &Sent) -> String {
    format!(
        "{scope}\n{id}\n{}\n{}",
        sent.path,
        sent.body.as_deref().unwrap_or_default()
    )
}

enum Next {
    Send(Sent),
    /// Nothing to send for it now.
    Skip,
    /// Left for later: held back, refused, or its card changed meanwhile.
    Later,
}

/// What a sync's journal and review passes left: rows for later, and whether a row the Journal tab reads changed.
#[derive(Default)]
pub struct Tally {
    pub left: usize,
    pub shown: bool,
}

/// What answering one write left.
enum Step {
    /// Acknowledged, and the row changed since: send again.
    Again,
    Done,
    Later,
    /// Left for the owner: a conflict now shows on the row.
    Conflict,
}

impl<S: CredentialStore> Session<S> {
    /// Pulls one feed, then sends this account's rows of it.
    pub(super) async fn sync_writing(
        self: &Arc<Self>,
        kind: Kind,
        pass: &Arc<Pass>,
        client: &Client,
        still: &Still,
        tally: &mut Tally,
    ) -> Result<(), Stop> {
        self.pull_writing(kind, pass, client, &mut tally.shown)
            .await?;
        for id in {
            let p = Arc::clone(pass);
            self.run(move |s| Ok::<_, Msg>(candidates(&s.conn()?, kind, &p.scope)?))
                .await?
        } {
            self.push_one(kind, pass, client, still, &id, tally).await?;
        }
        Ok(())
    }

    async fn pull_writing(
        self: &Arc<Self>,
        kind: Kind,
        pass: &Arc<Pass>,
        client: &Client,
        shown: &mut bool,
    ) -> Result<(), Stop> {
        let mut since = {
            let scope = pass.scope.clone();
            self.run(move |s| Ok::<_, Msg>(feed(&s.conn()?, kind, &scope)?))
                .await?
                .cursor
        };
        let mut restarted = false;
        loop {
            self.current(pass.generation)?;
            match client.records(kind.feed(), since.as_deref()).await {
                Ok(page) => {
                    let cursor = page.cursor.clone();
                    let p = Arc::clone(pass);
                    let (done, changed) = self
                        .run(move |s| {
                            s.apply(p.generation, |tx| {
                                let targets: HashSet<&str> =
                                    p.cards.iter().map(|c| c.key.as_str()).collect();
                                store_page(tx, kind, &p.scope, &targets, page)
                            })
                        })
                        .await?;
                    *shown |= changed;
                    if done {
                        return Ok(());
                    }
                    since = Some(cursor);
                }
                // A cursor the server can't continue: pull everything again, once, with a fresh baseline.
                Err(ApiError::CursorExpired | ApiError::InvalidInput)
                    if since.is_some() && !restarted =>
                {
                    tracing::info!(feed = kind.feed(), "a Game Journal feed starts over");
                    restarted = true;
                    since = None;
                    let p = Arc::clone(pass);
                    self.run(move |s| {
                        s.apply(p.generation, |tx| {
                            save_feed(
                                tx,
                                kind,
                                &Feed {
                                    scope: p.scope.clone(),
                                    ..Feed::default()
                                },
                            )
                        })
                    })
                    .await?;
                }
                Err(ApiError::RateLimited { retry_after }) => {
                    self.hold_off(pass.generation, retry_after).await?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn push_one(
        self: &Arc<Self>,
        kind: Kind,
        pass: &Arc<Pass>,
        client: &Client,
        still: &Still,
        id: &str,
        tally: &mut Tally,
    ) -> Result<(), Stop> {
        let mut rounds = 0;
        loop {
            self.current(pass.generation)?;
            let next = {
                let (p, id, still) = (Arc::clone(pass), id.to_string(), Arc::clone(still));
                self.run(move |s| {
                    s.apply(p.generation, |tx| {
                        s.prepare_write(tx, kind, &p, &still, &id)
                    })
                })
                .await?
            };
            let sent = match next {
                Next::Send(sent) => sent,
                Next::Skip => return Ok(()),
                Next::Later => {
                    tally.left += 1;
                    return Ok(());
                }
            };
            let method = if sent.delete {
                Method::DELETE
            } else {
                Method::PUT
            };
            let answer = client.write(method, &sent.path, sent.body.as_deref()).await;
            let answer = match answer {
                Err(Refusal::Api(ApiError::RateLimited { retry_after })) => {
                    self.hold_off(pass.generation, retry_after).await?;
                    continue;
                }
                Err(Refusal::Conflict(None)) => return Err(ApiError::BadAnswer.into()),
                Err(Refusal::Api(
                    e @ (ApiError::Unauthorized
                    | ApiError::Unreachable
                    | ApiError::Internal
                    | ApiError::BadAnswer
                    | ApiError::Conflict
                    | ApiError::CursorExpired),
                )) => return Err(e.into()),
                answer => answer,
            };
            let step = {
                let (p, id) = (Arc::clone(pass), id.to_string());
                self.run(move |s| {
                    s.apply(p.generation, |tx| {
                        s.write_answered(tx, kind, &p, &id, &sent, answer)
                    })
                })
                .await?
            };
            match step {
                Step::Again if rounds + 1 < ROUNDS => rounds += 1,
                Step::Done => return Ok(()),
                Step::Conflict => {
                    tally.left += 1;
                    tally.shown = true;
                    return Ok(());
                }
                Step::Again | Step::Later => {
                    tally.left += 1;
                    return Ok(());
                }
            }
        }
    }

    /// The write to send for row `id`: the one already out, replayed as is, else a new one, stored before it goes.
    fn prepare_write(
        &self,
        tx: &Transaction,
        kind: Kind,
        pass: &Pass,
        still: &Still,
        id: &str,
    ) -> Result<Next, Error> {
        let Some(l) = local(tx, kind, id)? else {
            return Ok(Next::Skip);
        };
        if l.conflict.is_some() || l.scope.as_deref().is_some_and(|s| s != pass.scope) {
            return Ok(Next::Skip);
        }
        let now = Instant::now();
        let held_key = (pass.scope.clone(), id.to_string());
        {
            let mut held = self.writing.held.lock().unwrap_or_else(|e| e.into_inner());
            held.retain(|_, until| *until > now);
            if held.contains_key(&held_key) {
                return Ok(Next::Later);
            }
        }
        let refused = |sent: &Sent| {
            self.writing
                .refused
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&refusal(&pass.scope, id, sent))
        };
        if let Some(sent) = l.sent {
            return Ok(if refused(&sent) {
                Next::Later
            } else {
                Next::Send(sent)
            });
        }
        if !l.dirty {
            return Ok(Next::Skip);
        }
        if l.deleted && l.revision.is_none() {
            remove(tx, kind, id)?;
            return Ok(Next::Skip);
        }
        let Some(card) = card_of(&pass.cards, &l.key) else {
            return Ok(Next::Skip);
        };
        // A twin lookup can regroup the library meanwhile: this row goes in the next sync.
        if pass.cards.iter().any(|c| c.key == card.key) && !still(&card.key, &card.keys) {
            self.wake_sync();
            return Ok(Next::Later);
        }
        let sent = build(kind, id, &l, &card);
        if refused(&sent) {
            return Ok(Next::Later);
        }
        tx.execute(
            &format!(
                "UPDATE {} SET sent = ?2, scope = ?3 WHERE id = ?1",
                kind.table()
            ),
            params![
                id,
                serde_json::to_string(&sent).expect("plain data serializes"),
                pass.scope
            ],
        )?;
        Ok(Next::Send(sent))
    }

    /// Applies Game Journal's answer to row `id`'s write `sent`.
    fn write_answered(
        &self,
        tx: &Transaction,
        kind: Kind,
        pass: &Pass,
        id: &str,
        sent: &Sent,
        answer: Result<Record, Refusal>,
    ) -> Result<Step, Error> {
        let table = kind.table();
        let Some(l) = local(tx, kind, id)? else {
            return Ok(Step::Done);
        };
        // The owner settled a conflict meanwhile: what this write did is in what they chose.
        if l.sent.as_ref() != Some(sent) {
            return Ok(Step::Done);
        }
        let targets: HashSet<&str> = pass.cards.iter().map(|c| c.key.as_str()).collect();
        let forget = || {
            tx.execute(
                &format!("UPDATE {table} SET sent = NULL WHERE id = ?1"),
                [id],
            )
            .map(drop)
        };
        let refuse = || {
            self.writing
                .refused
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(refusal(&pass.scope, id, sent));
        };
        match answer {
            Ok(_) if sent.delete => {
                remove(tx, kind, id)?;
                Ok(Step::Done)
            }
            Ok(r) => {
                let clean = !l.deleted && l.content == sent.content;
                let key = key_for(Some(&l.key), &r.copy_keys, &targets).unwrap_or(l.key);
                tx.execute(
                    &format!(
                        "UPDATE {table} SET revision = ?2, game_id = ?3, scope = ?4, key = ?5, sent = NULL,
                            dirty = ?6 WHERE id = ?1"
                    ),
                    params![id, r.revision, r.game_id, pass.scope, key, !clean],
                )?;
                Ok(if clean { Step::Done } else { Step::Again })
            }
            // Written on both sides: the review is Game Journal's id from now on, and the owner picks the words.
            Err(Refusal::Conflict(Some(current)))
                if kind == Kind::Review && sent.create && current.id != id =>
            {
                if local(tx, kind, &current.id)?.is_some_and(|o| o.waiting()) {
                    // That review has its own edit to send first; this one tries again after it.
                    forget()?;
                    return Ok(Step::Later);
                }
                remove(tx, kind, &current.id)?;
                let key = key_for(Some(&l.key), &current.copy_keys, &targets).unwrap_or(l.key);
                tx.execute(
                    &format!(
                        "UPDATE {table} SET id = ?2, key = ?3, conflict = ?4, sent = NULL, scope = ?5, game_id = ?6,
                            version = version + 1
                        WHERE id = ?1"
                    ),
                    params![id, current.id, key, json_of(&Some(&*current)), pass.scope, current.game_id],
                )?;
                Ok(Step::Conflict)
            }
            Err(Refusal::Conflict(Some(current))) => {
                tx.execute(
                    &format!("UPDATE {table} SET conflict = ?2, sent = NULL, version = version + 1 WHERE id = ?1"),
                    params![id, json_of(&Some(&*current))],
                )?;
                Ok(Step::Conflict)
            }
            Err(Refusal::Api(ApiError::NotFound)) if sent.delete => {
                remove(tx, kind, id)?;
                Ok(Step::Done)
            }
            // Purged on Game Journal: the text stays here until the owner chooses.
            Err(Refusal::Api(ApiError::NotFound)) if !sent.create => {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET conflict = 'null', sent = NULL, version = version + 1 WHERE id = ?1"
                    ),
                    [id],
                )?;
                Ok(Step::Conflict)
            }
            Err(Refusal::NewGames(wait)) => {
                let until = Instant::now() + Duration::from_secs(wait.unwrap_or(BUSY_WAIT));
                self.writing
                    .held
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((pass.scope.clone(), id.to_string()), until);
                Ok(Step::Later)
            }
            Err(e) => {
                tracing::warn!(feed = kind.feed(), error = ?e, "Game Journal didn't take a write");
                refuse();
                forget()?;
                Ok(Step::Later)
            }
        }
    }
}

/// The owner keeps one side of a conflict on row `id` of the card with these copy keys, as the panel showed it
/// (Game Journal's `revision`, none when gone). "This PC" sends this PC's version over Game Journal's revision (under a
/// new id when Game Journal no longer has it); "Game Journal" takes its version here. A conflict that moved on since
/// is left as it is now, for the owner to see.
pub fn resolve(
    conn: &Connection,
    kind: Kind,
    keys: &[String],
    id: &str,
    (keep, shown): (KeepSide, Option<i64>),
    scope: Option<&str>,
) -> Result<(), Error> {
    let gone = match kind {
        Kind::Journal => msg!(journalEntryGone),
        Kind::Review => msg!(reviewGone),
    };
    let tx = Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let Some(l) = local(&tx, kind, id)? else {
        return Err(gone.into());
    };
    let theirs_scope = l.scope.as_deref();
    if !keys.contains(&l.key) || scope.is_some_and(|s| theirs_scope.is_some_and(|t| t != s)) {
        return Err(gone.into());
    }
    let Some(theirs) = l.conflict else {
        return Ok(());
    };
    if theirs.as_ref().map(|r| r.revision) != shown {
        return Ok(());
    }
    let table = kind.table();
    match (keep, theirs) {
        (KeepSide::ThisPc, None) if l.deleted => remove(&tx, kind, id)?,
        (KeepSide::ThisPc, None) => {
            tx.execute(
                &format!(
                    "UPDATE {table} SET id = ?2, revision = NULL, game_id = NULL, sent = NULL, conflict = NULL,
                        version = version + 1,
                        dirty = 1 WHERE id = ?1"
                ),
                params![id, journal::new_id(&tx)?],
            )?;
        }
        (KeepSide::ThisPc, Some(r)) => {
            tx.execute(
                &format!(
                    "UPDATE {table} SET revision = ?2, sent = NULL, conflict = NULL, dirty = 1, version = version + 1
                    WHERE id = ?1"
                ),
                params![id, r.revision],
            )?;
        }
        (KeepSide::GameJournal, Some(r)) if r.deleted_at.is_none() => {
            store(&tx, kind, &r, &l.key, l.scope.as_deref())?;
        }
        (KeepSide::GameJournal, _) => remove(&tx, kind, id)?,
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
