//! Score sync, in the status pass (`.superpowers/2026-11-30-gamejournal-sync.md`, "Score (J1)"). A card's score is
//! the one set last across its copies (`game_prefs` `score`: half stars 1–10, 0 once cleared). Game Journal keeps one
//! rating per game with the time it was set (`ratedAt`, kept as sent): the later time wins, a tie keeps the stored
//! one, and there is no history. So each sync gives a card Game Journal's score where that is as new or newer
//! (`adopt`), then sends the cards whose score is newer than Game Journal's (`due`). A rating with a decimal is shown
//! at the nearest half star and is not sent back unless the owner changes it. Scores written here from one account
//! are never sent to another (`gj_score_origin`).

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{Connection, Transaction, params};
use serde::Serialize;

use super::{BATCH, BUSY_WAIT, Card, ItemResult, Memory, Pass, Pushed, Still, Stop, iso, millis};
use crate::cache::db;
use crate::gamejournal::client::Client;
use crate::gamejournal::{CredentialStore, Session};
use crate::library::Error;
use crate::msg::Msg;

/// A score as Guild keeps it: half stars 1–10 (0: cleared), and when it was set in unix seconds.
type Score = (u8, i64);

/// The card's score: the one set last across its copies, a tie going to the smallest key.
fn local(scores: &HashMap<String, Score>, card: &Card) -> Option<Score> {
    card.keys
        .iter()
        .filter_map(|k| scores.get(k).map(|&(s, at)| (k, s, at)))
        .min_by_key(|&(k, _, at)| (Reverse(at), k))
        .map(|(_, s, at)| (s, at))
}

/// Game Journal's rating as shown here: the nearest half star, 1–10; none (cleared) is 0.
fn rounded(rating: Option<f64>) -> u8 {
    rating.map_or(0, |r| r.round().clamp(1.0, 10.0) as u8)
}

/// A game's score on Game Journal: its rating (none: cleared) and when it was set, in ms.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Remote {
    rating: Option<f64>,
    at_ms: i64,
}

impl Remote {
    fn shown(self) -> Score {
        (rounded(self.rating), self.at_ms.div_euclid(1000))
    }
}

/// Game Journal's scores by game, and the games holding each copy key, read once per pass.
#[derive(Default)]
struct Games {
    score: HashMap<String, Remote>,
    by_key: HashMap<String, Vec<String>>,
}

fn games(conn: &Connection, scope: &str) -> Result<Games, Error> {
    let mut stmt = conn.prepare(
        "SELECT game_id, key, rating, rated_at_ms FROM gj_score_remote WHERE scope = ?1",
    )?;
    let rows = stmt.query_map([scope], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            Remote {
                rating: r.get(2)?,
                at_ms: r.get(3)?,
            },
        ))
    })?;
    let mut out = Games::default();
    for row in rows {
        let (game, key, remote) = row?;
        out.by_key.entry(key).or_default().push(game.clone());
        out.score.insert(game, remote);
    }
    Ok(out)
}

/// Game Journal's newest score among the games holding the card's copies, a tie going to the smallest game id.
fn newest(card: &Card, games: &Games) -> Option<Remote> {
    card.keys
        .iter()
        .filter_map(|k| games.by_key.get(k))
        .flatten()
        .map(|id| (id, games.score[id]))
        .min_by(|a, b| (Reverse(a.1.at_ms), a.0).cmp(&(Reverse(b.1.at_ms), b.0)))
        .map(|(_, r)| r)
}

/// Stores a game's score and copy keys, replacing what was known of that game's score.
pub(super) fn remember(
    conn: &Connection,
    scope: &str,
    game_id: &str,
    rating: Option<f64>,
    at_ms: i64,
    keys: &[String],
) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM gj_score_remote WHERE scope = ?1 AND game_id = ?2",
        [scope, game_id],
    )?;
    for key in keys {
        conn.execute(
            "INSERT OR REPLACE INTO gj_score_remote (scope, game_id, key, rating, rated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![scope, game_id, key, rating, at_ms],
        )?;
    }
    Ok(())
}

/// The account each copy key's score came from, with that score, while it is still the one shown.
fn origins(conn: &Connection) -> Result<HashMap<String, (String, Score)>, Error> {
    let mut stmt = conn.prepare("SELECT key, scope, score, at FROM gj_score_origin")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            (
                r.get::<_, String>(1)?,
                (r.get::<_, u8>(2)?, r.get::<_, i64>(3)?),
            ),
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn note_origin(
    conn: &Connection,
    scope: &str,
    card: &Card,
    (score, at): Score,
) -> Result<(), Error> {
    for key in &card.keys {
        conn.execute(
            "INSERT OR REPLACE INTO gj_score_origin (key, scope, score, at) VALUES (?1, ?2, ?3, ?4)",
            params![key, scope, score, at],
        )?;
    }
    Ok(())
}

/// Writes a score from Game Journal to the card's copies, noting the account it came from.
fn write_from(
    conn: &Connection,
    scope: &str,
    card: &Card,
    (score, at): Score,
) -> Result<(), Error> {
    db::write_score(conn, &card.keys, score, at)?;
    note_origin(conn, scope, card, (score, at))
}

/// The card shows a score another account gave it, which this one must not get.
fn from_other(
    origins: &HashMap<String, (String, Score)>,
    scope: &str,
    card: &Card,
    shown: Score,
) -> bool {
    card.keys.iter().any(|k| {
        origins
            .get(k)
            .is_some_and(|(from, seen)| from != scope && *seen == shown)
    })
}

/// Gives each card Game Journal's newest score for its copies where that isn't older than the local one (a tie goes
/// to Game Journal, as on the server). Returns how many cards changed.
pub(super) fn adopt(tx: &Transaction, pass: &Pass) -> Result<usize, Error> {
    let games = games(tx, &pass.scope)?;
    if games.score.is_empty() {
        return Ok(0);
    }
    let scores = db::lists(tx)?.score;
    let origins = origins(tx)?;
    let mut adopted = 0;
    for card in &pass.cards {
        let Some(remote) = newest(card, &games) else {
            continue;
        };
        let mine = local(&scores, card);
        if mine.is_some_and(|(_, at)| remote.at_ms < at * 1000) {
            continue;
        }
        let theirs = remote.shown();
        if mine.is_none() && theirs.0 == 0 {
            continue;
        }
        if mine != Some(theirs) {
            write_from(tx, &pass.scope, card, theirs)?;
            adopted += 1;
        } else if card.keys.iter().any(|k| {
            origins
                .get(k)
                .is_some_and(|(from, seen)| from != &pass.scope || *seen != theirs)
        }) {
            // Equal on both sides, it is this account's score too, so its pushes aren't held back by another's.
            note_origin(tx, &pass.scope, card, theirs)?;
        }
    }
    Ok(adopted)
}

/// A card whose score goes up: its index in the cards, and the score sent.
pub(super) struct Due {
    card: usize,
    sent: Score,
}

fn refusal(scope: &str, card: &Card, (score, at): Score) -> String {
    format!("score\n{scope}\n{}\n{score}:{at}", card.keys.join(" "))
}

/// The cards whose score is newer than Game Journal's, and how many were held back (asked to wait, or refused). A
/// clear goes up only when Game Journal has a score to clear; a score another account gave the card never goes.
pub(super) fn due(
    memory: &Memory,
    conn: &Connection,
    pass: &Pass,
) -> Result<(Vec<Due>, usize), Error> {
    let scores = db::lists(conn)?.score;
    if scores.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let games = games(conn, &pass.scope)?;
    let origins = origins(conn)?;
    let now = Instant::now();
    let held = memory.held.lock().unwrap_or_else(|e| e.into_inner());
    let refused = memory.refused.lock().unwrap_or_else(|e| e.into_inner());
    let (mut due, mut blocked) = (Vec::new(), 0);
    for (i, card) in pass.cards.iter().enumerate() {
        let Some(mine) = local(&scores, card) else {
            continue;
        };
        let remote = newest(card, &games);
        let newer = match remote {
            Some(r) => mine.1 * 1000 > r.at_ms && (mine.0 > 0 || r.rating.is_some()),
            None => mine.0 > 0,
        };
        if !newer || from_other(&origins, &pass.scope, card, mine) {
            continue;
        }
        let waiting = held
            .get(&(pass.scope.clone(), card.key.clone()))
            .is_some_and(|until| *until > now);
        if waiting || refused.contains(&refusal(&pass.scope, card, mine)) {
            blocked += 1;
            continue;
        }
        due.push(Due {
            card: i,
            sent: mine,
        });
    }
    Ok((due, blocked))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    copy_keys: Vec<String>,
    /// Null clears the score.
    rating: Option<u8>,
    rated_at: String,
}

impl<S: CredentialStore> Session<S> {
    /// Sends the cards whose score Game Journal hasn't got, as `push` sends statuses.
    pub(super) async fn push_scores(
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
                    rating: (d.sent.0 > 0).then_some(d.sent.0),
                    rated_at: iso(d.sent.1),
                })
                .collect();
            let results = loop {
                self.current(pass.generation)?;
                match client.push_statuses(&items).await {
                    Ok(results) => break results,
                    Err(crate::gamejournal::client::ApiError::RateLimited { retry_after }) => {
                        self.hold_off(pass.generation, retry_after).await?;
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            let p = Arc::clone(pass);
            let answered = self
                .run(move |s| {
                    s.apply(p.generation, |tx| {
                        s.scores_answered(tx, &p, &batch, results)
                    })
                })
                .await?;
            pushed.changed += answered.changed;
            pushed.refused += answered.refused;
            pushed.left += answered.left;
        }
        Ok(())
    }

    /// Records Game Journal's answers. Where its score won over the one sent (newer, or a tie), the card takes it,
    /// unless the owner changed the card meanwhile.
    fn scores_answered(
        &self,
        tx: &Transaction,
        pass: &Pass,
        batch: &[Due],
        results: Vec<ItemResult>,
    ) -> Result<Pushed, Error> {
        let scores = db::lists(tx)?.score;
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
                                "Game Journal didn't take a score"
                            );
                            out.left += 1;
                        }
                    }
                    continue;
                }
            };
            let Some(at_ms) = taken.rated_at.as_deref().and_then(millis) else {
                tracing::warn!(card = card.key, "an unreadable Game Journal score answer");
                out.left += 1;
                continue;
            };
            let remote = Remote {
                rating: taken.rating,
                at_ms,
            };
            remember(
                tx,
                &pass.scope,
                &taken.game_id,
                remote.rating,
                at_ms,
                &taken.copy_keys,
            )?;
            let winner = remote.shown();
            if winner != due.sent && local(&scores, card) == Some(due.sent) {
                write_from(tx, &pass.scope, card, winner)?;
                out.changed += 1;
            }
        }
        Ok(out)
    }
}

/// Drops the account's known scores before a full read of the feed, and what this build kept for other accounts.
pub(super) fn forget(tx: &Transaction, scope: &str, build: &str) -> Result<(), Error> {
    tx.execute("DELETE FROM gj_score_remote WHERE scope = ?1", [scope])?;
    tx.execute(
        "DELETE FROM gj_score_remote WHERE scope != ?1 AND substr(scope, 1, length(?2)) = ?2",
        [scope, build],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
