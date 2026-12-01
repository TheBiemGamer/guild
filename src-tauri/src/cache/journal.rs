//! The owner's journal entries and reviews. Owner data: a row stays on the copy key it was written for, and a card's
//! items are the rows on any of its copy keys, so regrouping never loses one. Guild writes on the card's target key
//! (its Steam key, else its only key) and keeps one review per card there.

use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::gamejournal::client::Record;
use crate::library::Error;
use crate::msg::Msg;

// Game Journal's limits. Lengths are UTF-16 code units, as its server and the UI's `maxlength` count them.
const TITLE_MAX: usize = 160;
const ENTRY_BODY_MAX: usize = 50_000;
const REVIEW_BODY_MAX: usize = 100_000;
const MOOD_MAX: usize = 80;
const DURATION_MAX: i64 = 100_000;
/// 0001-01-01 UTC: Game Journal reads the day played as `YYYY-MM-DD`, so its year has four digits.
const FIRST_DAY: i64 = -62_135_596_800;
const DAY: i64 = 86_400;
/// How long after a session ends a new entry still takes its time played.
const SESSION_WINDOW: i64 = 12 * 3600;

/// A text column with a fixed set of values. The first variant is what an unknown stored value reads as.
macro_rules! stored_enum {
    ($(#[$m:meta])* $name:ident { $first:ident = $first_text:literal $(, $variant:ident = $text:literal)* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
        #[serde(rename_all = "camelCase")]
        pub enum $name {
            $first,
            $($variant,)*
        }

        impl $name {
            pub(crate) fn as_str(self) -> &'static str {
                match self {
                    Self::$first => $first_text,
                    $(Self::$variant => $text,)*
                }
            }

            pub(crate) fn parse(s: &str) -> Self {
                match s {
                    $($text => Self::$variant,)*
                    _ => Self::$first,
                }
            }
        }
    };
}

stored_enum!(
    /// Major first: an entry whose level can't be read keeps its text hidden.
    SpoilerLevel { Major = "major", None = "none", Minor = "minor" }
);
stored_enum!(
    /// Who sees it on Game Journal once uploaded.
    Visibility { Private = "private", Unlisted = "unlisted", Public = "public" }
);
stored_enum!(ReviewStatus {
    Draft = "draft",
    Published = "published"
});

#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub id: String,
    pub title: Option<String>,
    pub body: String,
    /// The day played, as that day's UTC midnight in unix seconds.
    pub played_at: Option<i64>,
    pub duration_minutes: Option<i64>,
    pub mood: Option<String>,
    pub spoiler_level: SpoilerLevel,
    pub visibility: Visibility,
    /// Unix ms; never changes.
    pub written_at: i64,
    /// Unix ms.
    pub edited_at: i64,
    /// Deleted on this PC; shown only while in conflict.
    pub deleted: bool,
    pub conflict: Option<SyncConflict>,
    /// This PC's version of what is shown; an edit or delete names it and is refused once it moved on.
    pub version: i64,
}

/// Changed on this PC and on Game Journal: Game Journal's side, until the owner keeps one.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SyncConflict {
    /// Game Journal's version; none when it was deleted there.
    pub theirs: Option<Theirs>,
    /// When Game Journal's version was edited or deleted, in unix ms; unknown once it is gone for good.
    pub edited_at: Option<i64>,
    /// Game Journal's revision; none once it is gone for good. Keeping a side names it, so a newer one isn't decided
    /// unseen.
    pub revision: Option<i64>,
}

/// Game Journal's version of an entry or review; the other kind's fields are none.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Theirs {
    pub title: Option<String>,
    pub body: String,
    pub visibility: Visibility,
    pub played_at: Option<i64>,
    pub duration_minutes: Option<i64>,
    pub mood: Option<String>,
    pub spoiler_level: Option<SpoilerLevel>,
    pub rating: Option<f64>,
    pub contains_spoilers: Option<bool>,
    pub status: Option<ReviewStatus>,
}

/// What is stored, after `entry_fields` mapped the form onto it.
#[derive(Debug, Clone)]
pub struct EntryFields {
    pub title: Option<String>,
    pub body: String,
    /// Any time on the day played, in unix seconds; stored as that day's UTC midnight.
    pub played_at: Option<i64>,
    pub duration_minutes: Option<i64>,
    pub mood: Option<String>,
    pub spoiler_level: SpoilerLevel,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub id: String,
    pub title: Option<String>,
    pub body: String,
    /// 0–10 in steps of 0.1.
    pub rating: Option<f64>,
    pub contains_spoilers: bool,
    pub visibility: Visibility,
    pub status: ReviewStatus,
    /// Unix ms.
    pub published_at: Option<i64>,
    /// Unix ms.
    pub edited_at: i64,
    /// Deleted on this PC; shown only while in conflict.
    pub deleted: bool,
    pub conflict: Option<SyncConflict>,
    /// This PC's version of what is shown; an edit or delete names it and is refused once it moved on.
    pub version: i64,
}

/// What is stored, after `review_fields` mapped the form onto it.
#[derive(Debug, Clone)]
pub struct ReviewFields {
    pub title: Option<String>,
    pub body: String,
    pub rating: Option<f64>,
    pub contains_spoilers: bool,
    pub visibility: Visibility,
    pub status: ReviewStatus,
}

/// What the Journal tab's entry form sends: the text and two toggles.
#[derive(Debug, Clone, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct EntryForm {
    pub body: String,
    pub spoilers: bool,
    pub private: bool,
    /// A new entry's day played (any time on that day, in unix seconds); an edit keeps its own.
    pub played_at: Option<i64>,
    /// A new entry's time played, as the composer showed it (`JournalView::session_minutes`); an edit keeps its own.
    pub duration_minutes: Option<i64>,
}

/// What the Journal tab's review form sends.
#[derive(Debug, Clone, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewForm {
    pub body: String,
    pub spoilers: bool,
    pub published: bool,
}

/// A card's Journal tab.
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct JournalView {
    /// Newest first by the day played (else the day written), then by when written.
    pub entries: Vec<JournalEntry>,
    /// The review on the card's target key, which Guild edits.
    pub review: Option<Review>,
    /// Reviews on the card's other keys, shown read-only.
    pub others: Vec<Review>,
    /// The minutes of the last session Guild timed for this card when it ended within `SESSION_WINDOW`; the composer
    /// shows them, and a new entry saves what it showed.
    pub session_minutes: Option<i64>,
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Trimmed text, or none when empty.
fn optional(text: Option<&str>, max: usize, too_long: Msg) -> Result<Option<String>, Msg> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if utf16_len(t) > max => Err(too_long),
        t => Ok(t.map(str::to_owned)),
    }
}

fn body(text: &str, max: usize) -> Result<String, Msg> {
    let text = text.trim();
    if text.is_empty() {
        return Err(msg!(writeSomething));
    }
    if utf16_len(text) > max {
        return Err(msg!(bodyTooLong, max = max.to_string()));
    }
    Ok(text.to_owned())
}

fn title(text: Option<&str>) -> Result<Option<String>, Msg> {
    optional(
        text,
        TITLE_MAX,
        msg!(titleTooLong, max = TITLE_MAX.to_string()),
    )
}

struct Entry {
    title: Option<String>,
    body: String,
    played_at: Option<i64>,
    duration_minutes: Option<i64>,
    mood: Option<String>,
}

fn check_entry(f: &EntryFields, now: i64) -> Result<Entry, Msg> {
    let played_at = match f.played_at {
        // A day ahead covers time zones east of UTC, whose today is already tomorrow there.
        Some(p) if !(FIRST_DAY..=now + DAY).contains(&p) => return Err(msg!(playedOnOutOfRange)),
        p => p.map(|p| p - p.rem_euclid(DAY)),
    };
    if f.duration_minutes
        .is_some_and(|d| !(0..=DURATION_MAX).contains(&d))
    {
        return Err(msg!(durationOutOfRange, max = DURATION_MAX.to_string()));
    }
    Ok(Entry {
        title: title(f.title.as_deref())?,
        body: body(&f.body, ENTRY_BODY_MAX)?,
        played_at,
        duration_minutes: f.duration_minutes,
        mood: optional(
            f.mood.as_deref(),
            MOOD_MAX,
            msg!(moodTooLong, max = MOOD_MAX.to_string()),
        )?,
    })
}

/// Rounded to one decimal; none stays none.
fn rating(r: Option<f64>) -> Result<Option<f64>, Msg> {
    match r {
        Some(r) if !(0.0..=10.0).contains(&r) => Err(msg!(ratingOutOfRange)),
        r => Ok(r.map(|r| (r * 10.0).round() / 10.0)),
    }
}

/// A lowercase UUID v4. SQLite's `randomblob` is seeded by the OS layer, which is enough for ids that only need to be
/// unique, without adding a crate.
pub(crate) fn new_id(conn: &Connection) -> rusqlite::Result<String> {
    let mut b: Vec<u8> = conn.query_row("SELECT randomblob(16)", [], |r| r.get(0))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// A live (not deleted) row's key, if the writer may reach it.
fn live(
    conn: &Connection,
    table: &'static str,
    id: &str,
    scope: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        &format!(
            "SELECT key FROM {table} WHERE id = ?1 AND deleted_at IS NULL AND {}",
            reachable(2)
        ),
        params![id, scope],
        |r| r.get(0),
    )
    .optional()
}

/// A row Game Journal has never seen (never acknowledged, never sent, no conflict) goes at once; others keep a
/// tombstone until sync sends the delete. Refused when the row changed since the owner saw it (`seen`).
fn delete(
    conn: &Connection,
    table: &'static str,
    id: &str,
    seen: i64,
    now_ms: i64,
) -> Result<(), Error> {
    let gone = conn.execute(
        &format!(
            "DELETE FROM {table}
            WHERE id = ?1 AND version = ?2 AND revision IS NULL AND sent IS NULL AND conflict IS NULL"
        ),
        params![id, seen],
    )?;
    if gone == 0 {
        let marked = conn.execute(
            &format!(
                "UPDATE {table} SET deleted_at = ?3, edited_at = ?3, dirty = 1, version = version + 1
                WHERE id = ?1 AND version = ?2"
            ),
            params![id, seen, now_ms],
        )?;
        if marked == 0 {
            return Err(msg!(changedBeforeDelete).into());
        }
    }
    Ok(())
}

/// A time from Game Journal in unix ms.
pub(crate) fn ms(iso: &str) -> Option<i64> {
    Some(iso.parse::<jiff::Timestamp>().ok()?.as_millisecond())
}

/// The `conflict` column: Game Journal's record, or JSON `null` once it is gone there for good.
fn conflict(json: Option<String>) -> Option<SyncConflict> {
    let theirs: Option<Record> = serde_json::from_str(&json?).ok()?;
    let lower = |s: &str| s.to_ascii_lowercase();
    Some(match theirs {
        Some(r) if r.deleted_at.is_none() => SyncConflict {
            edited_at: ms(&r.edited_at),
            revision: Some(r.revision),
            theirs: Some(Theirs {
                played_at: played_day(r.played_at.as_deref()),
                visibility: Visibility::parse(&lower(&r.visibility)),
                spoiler_level: r
                    .spoiler_level
                    .as_deref()
                    .map(|l| SpoilerLevel::parse(&lower(l))),
                status: r.status.as_deref().map(|l| ReviewStatus::parse(&lower(l))),
                title: r.title,
                body: r.body,
                duration_minutes: r.duration_minutes,
                mood: r.mood,
                rating: r.rating,
                contains_spoilers: r.contains_spoilers,
            }),
        },
        Some(r) => SyncConflict {
            edited_at: r.deleted_at.as_deref().and_then(ms),
            revision: Some(r.revision),
            theirs: None,
        },
        None => SyncConflict {
            edited_at: None,
            revision: None,
            theirs: None,
        },
    })
}

/// A played date from Game Journal as its UTC day, in unix seconds.
fn played_day(iso: Option<&str>) -> Option<i64> {
    let s = ms(iso?)?.div_euclid(1000);
    Some(s - s.rem_euclid(DAY))
}

/// Who writes, and when: the account signed in (`None` when signed out). Signed in, rows another account synced are
/// out of reach.
#[derive(Clone, Copy, Debug)]
pub struct Writer<'a> {
    pub scope: Option<&'a str>,
    pub now_ms: i64,
}

/// The SQL that keeps rows of the account in `?{n}` and unsynced ones; every row when it is NULL.
fn reachable(n: usize) -> String {
    format!("(?{n} IS NULL OR scope IS NULL OR scope = ?{n})")
}

fn entry_row(r: &Row) -> rusqlite::Result<JournalEntry> {
    entry_row_at(r, 0)
}

fn entry_row_at(r: &Row, at: usize) -> rusqlite::Result<JournalEntry> {
    Ok(JournalEntry {
        id: r.get(at)?,
        title: r.get(at + 1)?,
        body: r.get(at + 2)?,
        played_at: r.get(at + 3)?,
        duration_minutes: r.get(at + 4)?,
        mood: r.get(at + 5)?,
        spoiler_level: SpoilerLevel::parse(&r.get::<_, String>(at + 6)?),
        visibility: Visibility::parse(&r.get::<_, String>(at + 7)?),
        written_at: r.get(at + 8)?,
        edited_at: r.get(at + 9)?,
        deleted: r.get::<_, Option<i64>>(at + 10)?.is_some(),
        conflict: conflict(r.get(at + 11)?),
        version: r.get(at + 12)?,
    })
}

fn review_row(r: &Row) -> rusqlite::Result<(String, Review)> {
    Ok((
        r.get(0)?,
        Review {
            id: r.get(1)?,
            title: r.get(2)?,
            body: r.get(3)?,
            rating: r.get(4)?,
            contains_spoilers: r.get(5)?,
            visibility: Visibility::parse(&r.get::<_, String>(6)?),
            status: ReviewStatus::parse(&r.get::<_, String>(7)?),
            published_at: r.get(8)?,
            edited_at: r.get(9)?,
            deleted: r.get::<_, Option<i64>>(10)?.is_some(),
            conflict: conflict(r.get(11)?),
            version: r.get(12)?,
        },
    ))
}

const ENTRY_COLUMNS: &str = "id, title, body, played_at, duration_minutes, mood, spoiler_level, visibility, \
    written_at, edited_at, deleted_at, conflict, version";
const REVIEW_COLUMNS: &str = "key, id, title, body, rating, contains_spoilers, visibility, status, published_at, \
    edited_at, deleted_at, conflict, version";

/// An entry by id, a tombstone too, with its key.
pub(crate) fn entry(
    conn: &Connection,
    id: &str,
) -> rusqlite::Result<Option<(String, JournalEntry)>> {
    conn.query_row(
        &format!("SELECT key, {ENTRY_COLUMNS} FROM journal_entries WHERE id = ?1"),
        [id],
        |r| {
            let key = r.get(0)?;
            Ok((key, entry_row_at(r, 1)?))
        },
    )
    .optional()
}

/// A review by id, a tombstone too, with its key.
pub(crate) fn review(conn: &Connection, id: &str) -> rusqlite::Result<Option<(String, Review)>> {
    conn.query_row(
        &format!("SELECT {REVIEW_COLUMNS} FROM reviews WHERE id = ?1"),
        [id],
        review_row,
    )
    .optional()
}

/// Stores Game Journal's entry on `key` as agreed (nothing left to send), for the account `scope`.
pub(crate) fn store_entry(
    conn: &Connection,
    r: &Record,
    key: &str,
    scope: Option<&str>,
) -> Result<(), Error> {
    let (Some(written), Some(edited)) = (r.written_at.as_deref().and_then(ms), ms(&r.edited_at))
    else {
        return Err(Error::Msg(msg!(gameJournalBadAnswer)));
    };
    let played = played_day(r.played_at.as_deref());
    let lower = |s: Option<&str>| s.unwrap_or_default().to_ascii_lowercase();
    conn.execute(
        "INSERT INTO journal_entries (id, key, title, body, played_at, duration_minutes, mood, spoiler_level,
            visibility, written_at, edited_at, revision, deleted_at, dirty, scope, game_id, sent, conflict)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, 0, ?13, ?14, NULL, NULL)
        ON CONFLICT(id) DO UPDATE SET key = excluded.key, title = excluded.title, body = excluded.body,
            played_at = excluded.played_at, duration_minutes = excluded.duration_minutes, mood = excluded.mood,
            spoiler_level = excluded.spoiler_level, visibility = excluded.visibility,
            written_at = excluded.written_at, edited_at = excluded.edited_at, revision = excluded.revision,
            deleted_at = NULL, dirty = 0, scope = excluded.scope, game_id = excluded.game_id, sent = NULL,
            conflict = NULL,
            -- Only a change the tab shows moves the version: an echo of this PC's own upload doesn't.
            version = journal_entries.version + (journal_entries.title IS NOT excluded.title
                OR journal_entries.body IS NOT excluded.body OR journal_entries.played_at IS NOT excluded.played_at
                OR journal_entries.duration_minutes IS NOT excluded.duration_minutes
                OR journal_entries.mood IS NOT excluded.mood
                OR journal_entries.spoiler_level IS NOT excluded.spoiler_level
                OR journal_entries.visibility IS NOT excluded.visibility
                OR journal_entries.deleted_at IS NOT NULL OR journal_entries.conflict IS NOT NULL)",
        params![
            r.id,
            key,
            r.title,
            r.body,
            played,
            r.duration_minutes,
            r.mood,
            SpoilerLevel::parse(&lower(r.spoiler_level.as_deref())).as_str(),
            Visibility::parse(&lower(Some(&r.visibility))).as_str(),
            written,
            edited,
            r.revision,
            scope,
            r.game_id
        ],
    )?;
    Ok(())
}

/// Stores Game Journal's review on `key` as agreed (nothing left to send), for the account `scope`.
pub(crate) fn store_review(
    conn: &Connection,
    r: &Record,
    key: &str,
    scope: Option<&str>,
) -> Result<(), Error> {
    let Some(edited) = ms(&r.edited_at) else {
        return Err(Error::Msg(msg!(gameJournalBadAnswer)));
    };
    let lower = |s: Option<&str>| s.unwrap_or_default().to_ascii_lowercase();
    conn.execute(
        "INSERT INTO reviews (id, key, title, body, rating, contains_spoilers, visibility, status, published_at,
            edited_at, revision, deleted_at, dirty, scope, game_id, sent, conflict)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, 0, ?12, ?13, NULL, NULL)
        ON CONFLICT(id) DO UPDATE SET key = excluded.key, title = excluded.title, body = excluded.body,
            rating = excluded.rating, contains_spoilers = excluded.contains_spoilers,
            visibility = excluded.visibility, status = excluded.status, published_at = excluded.published_at,
            edited_at = excluded.edited_at, revision = excluded.revision, deleted_at = NULL, dirty = 0,
            scope = excluded.scope, game_id = excluded.game_id, sent = NULL, conflict = NULL,
            -- Only a change the tab shows moves the version: an echo of this PC's own upload doesn't.
            version = reviews.version + (reviews.title IS NOT excluded.title OR reviews.body IS NOT excluded.body
                OR reviews.rating IS NOT excluded.rating
                OR reviews.contains_spoilers IS NOT excluded.contains_spoilers
                OR reviews.visibility IS NOT excluded.visibility OR reviews.status IS NOT excluded.status
                OR reviews.deleted_at IS NOT NULL OR reviews.conflict IS NOT NULL)",
        params![
            r.id,
            key,
            r.title,
            r.body,
            r.rating,
            r.contains_spoilers.unwrap_or(false),
            Visibility::parse(&lower(Some(&r.visibility))).as_str(),
            ReviewStatus::parse(&lower(r.status.as_deref())).as_str(),
            r.published_at.as_deref().and_then(ms),
            edited,
            r.revision,
            scope,
            r.game_id
        ],
    )?;
    Ok(())
}

/// The Journal tab of the card with these copy keys, its target key first, as the account `scope` sees it (every row
/// when signed out).
pub fn view(conn: &Connection, keys: &[String], scope: Option<&str>) -> Result<JournalView, Error> {
    let args = || {
        let mut args: Vec<Option<&str>> = keys.iter().map(|k| Some(k.as_str())).collect();
        args.push(scope);
        params_from_iter(args)
    };
    let filter = reachable(keys.len() + 1);
    let entries = conn
        .prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
            FROM journal_entries WHERE (deleted_at IS NULL OR conflict IS NOT NULL) AND key IN ({}) AND {filter}
            ORDER BY coalesce(played_at, written_at / 1000 - (written_at / 1000) % 86400) DESC, written_at DESC",
            marks(keys.len())
        ))?
        .query_map(args(), entry_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut review = None;
    let mut others = Vec::new();
    let rows = conn
        .prepare(&format!(
            "SELECT {REVIEW_COLUMNS}
            FROM reviews WHERE (deleted_at IS NULL OR conflict IS NOT NULL) AND key IN ({}) AND {filter}
            ORDER BY edited_at DESC",
            marks(keys.len())
        ))?
        .query_map(args(), review_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (key, r) in rows {
        if review.is_none() && keys.first() == Some(&key) {
            review = Some(r);
        } else {
            others.push(r);
        }
    }
    Ok(JournalView {
        entries,
        review,
        others,
        session_minutes: None,
    })
}

/// The minutes of the last play session Guild timed on these copies (`playtime`; Steam's own launches aren't timed
/// here), when it ended within `SESSION_WINDOW` of `now_s`; none for one shorter than half a minute.
pub fn last_session(conn: &Connection, keys: &[String], now_s: i64) -> Result<Option<i64>, Error> {
    let last: Option<(i64, i64)> = conn
        .query_row(
            &format!(
                "SELECT started + seconds, seconds FROM playtime WHERE key IN ({})
                ORDER BY started + seconds DESC LIMIT 1",
                marks(keys.len())
            ),
            params_from_iter(keys),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(last
        .filter(|&(ended, _)| (0..=SESSION_WINDOW).contains(&(now_s - ended)))
        .map(|(_, seconds)| (seconds + 30) / 60)
        .filter(|&m| m > 0))
}

/// One spoilers toggle: off is none; on keeps a stored level, and makes an entry without one major.
fn spoiler_level(stored: SpoilerLevel, on: bool) -> SpoilerLevel {
    match (on, stored) {
        (false, _) => SpoilerLevel::None,
        (true, SpoilerLevel::None) => SpoilerLevel::Major,
        (true, level) => level,
    }
}

/// One Private toggle: on is private; off makes a private one public and keeps unlisted.
fn entry_visibility(stored: Visibility, private: bool) -> Visibility {
    match (private, stored) {
        (true, _) => Visibility::Private,
        (false, Visibility::Private) => Visibility::Public,
        (false, v) => v,
    }
}

/// The entry the form saves. An edit of entry `id` keeps what the form doesn't show (title, mood, day and time
/// played), and its spoiler level and visibility unless the owner flipped that toggle.
pub fn entry_fields(
    conn: &Connection,
    id: Option<&str>,
    form: &EntryForm,
) -> Result<EntryFields, Error> {
    let Some(id) = id else {
        return Ok(EntryFields {
            title: None,
            body: form.body.clone(),
            played_at: form.played_at,
            duration_minutes: form.duration_minutes,
            mood: None,
            spoiler_level: spoiler_level(SpoilerLevel::None, form.spoilers),
            visibility: entry_visibility(Visibility::Private, form.private),
        });
    };
    let stored = conn
        .query_row(
            "SELECT title, played_at, duration_minutes, mood, spoiler_level, visibility FROM journal_entries
            WHERE id = ?1",
            [id],
            |r| {
                Ok(EntryFields {
                    title: r.get(0)?,
                    body: form.body.clone(),
                    played_at: r.get(1)?,
                    duration_minutes: r.get(2)?,
                    mood: r.get(3)?,
                    spoiler_level: SpoilerLevel::parse(&r.get::<_, String>(4)?),
                    visibility: Visibility::parse(&r.get::<_, String>(5)?),
                })
            },
        )
        .optional()?
        .ok_or(msg!(journalEntryGone))?;
    Ok(EntryFields {
        spoiler_level: spoiler_level(stored.spoiler_level, form.spoilers),
        visibility: entry_visibility(stored.visibility, form.private),
        ..stored
    })
}

/// The review the form saves. Its visibility follows a change of the publish choice (published is public, a draft
/// private) and is kept otherwise; an edit of review `id` keeps its title and old rating, which the form doesn't show.
pub fn review_fields(
    conn: &Connection,
    id: Option<&str>,
    form: &ReviewForm,
) -> Result<ReviewFields, Error> {
    let status = match form.published {
        true => ReviewStatus::Published,
        false => ReviewStatus::Draft,
    };
    let follows = match status {
        ReviewStatus::Published => Visibility::Public,
        ReviewStatus::Draft => Visibility::Private,
    };
    let stored = match id {
        None => None,
        Some(id) => Some(
            conn.query_row(
                "SELECT title, rating, visibility, status FROM reviews WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<f64>>(1)?,
                        Visibility::parse(&r.get::<_, String>(2)?),
                        ReviewStatus::parse(&r.get::<_, String>(3)?),
                    ))
                },
            )
            .optional()?
            .ok_or(msg!(reviewGone))?,
        ),
    };
    let (title, rating, visibility) = match stored {
        Some((title, rating, visibility, was)) => (
            title,
            rating,
            if was == status { visibility } else { follows },
        ),
        None => (None, None, follows),
    };
    Ok(ReviewFields {
        title,
        body: form.body.clone(),
        rating,
        contains_spoilers: form.spoilers,
        visibility,
        status,
    })
}

/// Writes a new entry on the target key (`keys[0]`), or edits entry `id` of this card as it was when last edited at
/// `seen` (refused when it changed since). Returns its id.
pub fn save_entry(
    conn: &Connection,
    keys: &[String],
    edit: Option<(&str, i64)>,
    fields: &EntryFields,
    w: Writer,
) -> Result<String, Error> {
    let now_ms = w.now_ms;
    let e = check_entry(fields, now_ms.div_euclid(1000))?;
    let (spoiler, visibility) = (fields.spoiler_level.as_str(), fields.visibility.as_str());
    let Some((id, seen)) = edit else {
        let id = new_id(conn)?;
        conn.execute(
            "INSERT INTO journal_entries (id, key, title, body, played_at, duration_minutes, mood, spoiler_level,
                visibility, written_at, edited_at, scope)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            params![
                id,
                keys[0],
                e.title,
                e.body,
                e.played_at,
                e.duration_minutes,
                e.mood,
                spoiler,
                visibility,
                now_ms,
                w.scope
            ],
        )?;
        return Ok(id);
    };
    match live(conn, "journal_entries", id, w.scope)? {
        Some(key) if keys.contains(&key) => {}
        _ => return Err(msg!(journalEntryGone).into()),
    }
    let changed = conn.execute(
        "UPDATE journal_entries SET title = ?2, body = ?3, played_at = ?4, duration_minutes = ?5, mood = ?6,
            spoiler_level = ?7, visibility = ?8, edited_at = ?9, dirty = 1, scope = coalesce(scope, ?11),
            version = version + 1
        WHERE id = ?1 AND version = ?10",
        params![
            id,
            e.title,
            e.body,
            e.played_at,
            e.duration_minutes,
            e.mood,
            spoiler,
            visibility,
            now_ms,
            seen,
            w.scope
        ],
    )?;
    if changed == 0 {
        return Err(msg!(editedMeanwhile).into());
    }
    Ok(id.to_owned())
}

/// Deletes entry `id` of this card as it was when last edited at `seen`.
pub fn delete_entry(
    conn: &Connection,
    keys: &[String],
    (id, seen): (&str, i64),
    w: Writer,
) -> Result<(), Error> {
    match live(conn, "journal_entries", id, w.scope)? {
        Some(key) if keys.contains(&key) => delete(conn, "journal_entries", id, seen, w.now_ms),
        _ => Err(msg!(journalEntryGone).into()),
    }
}

/// Writes the card's review on its target key (`keys[0]`): a new one when `edit` is none, else an edit of review `id`
/// as it was when last edited at `seen`. Only one live review per target key in the writer's reach: a second new one
/// is refused.
pub fn save_review(
    conn: &Connection,
    keys: &[String],
    edit: Option<(&str, i64)>,
    fields: &ReviewFields,
    w: Writer,
) -> Result<String, Error> {
    let now_ms = w.now_ms;
    let title = title(fields.title.as_deref())?;
    let body = body(&fields.body, REVIEW_BODY_MAX)?;
    let rating = rating(fields.rating)?;
    let (visibility, status) = (fields.visibility.as_str(), fields.status.as_str());
    let Some((id, seen)) = edit else {
        let taken: Option<String> = conn
            .query_row(
                &format!(
                    "SELECT id FROM reviews WHERE key = ?1 AND deleted_at IS NULL AND {}",
                    reachable(2)
                ),
                params![&keys[0], w.scope],
                |r| r.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return Err(msg!(reviewExists).into());
        }
        let id = new_id(conn)?;
        let published = (fields.status == ReviewStatus::Published).then_some(now_ms);
        conn.execute(
            "INSERT INTO reviews (id, key, title, body, rating, contains_spoilers, visibility, status, published_at,
                edited_at, scope)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                keys[0],
                title,
                body,
                rating,
                fields.contains_spoilers,
                visibility,
                status,
                published,
                now_ms,
                w.scope
            ],
        )?;
        return Ok(id);
    };
    match live(conn, "reviews", id, w.scope)? {
        Some(key) if key == keys[0] => {}
        _ => return Err(msg!(reviewGone).into()),
    }
    let changed = conn.execute(
        "UPDATE reviews SET title = ?2, body = ?3, rating = ?4, contains_spoilers = ?5, visibility = ?6,
            status = ?7, published_at = CASE WHEN ?7 = 'published' THEN coalesce(published_at, ?8) END,
            edited_at = ?8, dirty = 1, scope = coalesce(scope, ?10), version = version + 1
        WHERE id = ?1 AND version = ?9",
        params![
            id,
            title,
            body,
            rating,
            fields.contains_spoilers,
            visibility,
            status,
            now_ms,
            seen,
            w.scope
        ],
    )?;
    if changed == 0 {
        return Err(msg!(editedMeanwhile).into());
    }
    Ok(id.to_owned())
}

/// Deletes the card's own review as it was when last edited at `seen`; the read-only ones on its other keys can't be.
pub fn delete_review(
    conn: &Connection,
    keys: &[String],
    (id, seen): (&str, i64),
    w: Writer,
) -> Result<(), Error> {
    match live(conn, "reviews", id, w.scope)? {
        Some(key) if key == keys[0] => delete(conn, "reviews", id, seen, w.now_ms),
        _ => Err(msg!(reviewGone).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_000_000_000;

    fn db() -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::cache::db::open(&tmp.path().join("library.sqlite")).unwrap();
        (tmp, conn)
    }

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| s.to_string()).collect()
    }

    fn fields(body: &str) -> EntryFields {
        EntryFields {
            title: None,
            body: body.into(),
            played_at: None,
            duration_minutes: None,
            mood: None,
            spoiler_level: SpoilerLevel::None,
            visibility: Visibility::Private,
        }
    }

    fn review(body: &str) -> ReviewFields {
        ReviewFields {
            title: None,
            body: body.into(),
            rating: None,
            contains_spoilers: false,
            visibility: Visibility::Private,
            status: ReviewStatus::Draft,
        }
    }

    fn w(now_ms: i64) -> Writer<'static> {
        Writer {
            scope: None,
            now_ms,
        }
    }

    /// The version of the row the UI showed.
    fn seen(conn: &Connection, id: &str) -> i64 {
        conn.query_row(
            "SELECT version FROM journal_entries WHERE id = ?1 UNION SELECT version FROM reviews WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap_or(-1)
    }

    /// Stores Game Journal's version as a pull does.
    fn pull(conn: &Connection, table: &str, id: &str, revision: i64, body: &str) {
        let r: Record = serde_json::from_value(serde_json::json!({
            "id": id, "gameId": "g1", "copyKeys": ["steam-1"], "title": null, "body": body,
            "visibility": "PRIVATE", "status": "DRAFT", "spoilerLevel": "NONE",
            "writtenAt": "2026-11-30T10:00:00Z", "editedAt": "2026-11-30T10:00:00Z",
            "revision": revision, "deletedAt": null
        }))
        .unwrap();
        match table {
            "reviews" => store_review(conn, &r, "steam-1", None).unwrap(),
            _ => store_entry(conn, &r, "steam-1", None).unwrap(),
        }
    }

    fn msg_of(e: Error) -> String {
        Msg::from(e).code
    }

    fn rows(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn ids_are_lowercase_uuid_v4() {
        let (_tmp, conn) = db();
        let a = new_id(&conn).unwrap();
        let b = new_id(&conn).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "4");
        assert!("89ab".contains(&a[19..20]));
        assert!(
            a.chars()
                .all(|c| c == '-' || c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
    }

    #[test]
    fn entries_are_written_edited_and_read_per_card() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1", "epic-A"]);
        let mut f = EntryFields {
            title: Some("  Nameless King ".into()),
            body: " Took eleven tries. \n".into(),
            played_at: Some(1_795_960_000),
            duration_minutes: Some(130),
            mood: Some("tired".into()),
            spoiler_level: SpoilerLevel::Minor,
            visibility: Visibility::Private,
        };
        let id = save_entry(&conn, &card, None, &f, w(NOW)).unwrap();
        let v = view(&conn, &card, None).unwrap();
        assert_eq!(v.entries.len(), 1);
        let e = &v.entries[0];
        assert_eq!(e.id, id);
        assert_eq!(e.title.as_deref(), Some("Nameless King"));
        assert_eq!(e.body, "Took eleven tries.");
        assert_eq!(e.played_at, Some(1_795_910_400));
        assert_eq!((e.written_at, e.edited_at), (NOW, NOW));
        let key: String = conn
            .query_row("SELECT key FROM journal_entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(key, "steam-1");

        f.title = Some("   ".into());
        f.mood = None;
        save_entry(&conn, &card, Some((&id, seen(&conn, &id))), &f, w(NOW + 5)).unwrap();
        let e = &view(&conn, &card, None).unwrap().entries[0];
        assert_eq!((e.title.as_deref(), e.mood.as_deref()), (None, None));
        assert_eq!((e.written_at, e.edited_at), (NOW, NOW + 5));

        // Found through any of the card's keys, also after the card split.
        assert_eq!(
            view(&conn, &keys(&["steam-1"]), None)
                .unwrap()
                .entries
                .len(),
            1
        );
        assert!(
            view(&conn, &keys(&["epic-A"]), None)
                .unwrap()
                .entries
                .is_empty()
        );
        // An entry of another card can't be edited from this one.
        let other = keys(&["gog-9"]);
        assert_eq!(
            msg_of(
                save_entry(&conn, &other, Some((&id, seen(&conn, &id))), &f, w(NOW)).unwrap_err()
            ),
            "journalEntryGone"
        );
    }

    #[test]
    fn an_entry_on_another_key_of_the_card_counts() {
        let (_tmp, conn) = db();
        // Written while the Epic copy was its own card; the card has since merged with Steam.
        let id = save_entry(&conn, &keys(&["epic-A"]), None, &fields("before"), w(NOW)).unwrap();
        let card = keys(&["steam-1", "epic-A"]);
        assert_eq!(view(&conn, &card, None).unwrap().entries[0].id, id);
        save_entry(
            &conn,
            &card,
            Some((&id, seen(&conn, &id))),
            &fields("after"),
            w(NOW + 1),
        )
        .unwrap();
        assert_eq!(view(&conn, &card, None).unwrap().entries[0].body, "after");
    }

    #[test]
    fn entries_are_newest_first_by_day_played() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let at = |day: i64| EntryFields {
            played_at: Some(946_684_800 + day * DAY),
            ..fields(&format!("day {day}"))
        };
        save_entry(&conn, &card, None, &at(10), w(NOW)).unwrap();
        save_entry(&conn, &card, None, &at(30), w(NOW + 1)).unwrap();
        save_entry(&conn, &card, None, &at(20), w(NOW + 2)).unwrap();
        save_entry(&conn, &card, None, &at(30), w(NOW + 3)).unwrap();
        // No day played: the day it was written, which is later than all of the above.
        save_entry(&conn, &card, None, &fields("undated"), w(NOW + 4)).unwrap();
        let bodies: Vec<String> = view(&conn, &card, None)
            .unwrap()
            .entries
            .into_iter()
            .map(|e| e.body)
            .collect();
        assert_eq!(bodies, ["undated", "day 30", "day 30", "day 20", "day 10"]);
        let written: Vec<i64> = view(&conn, &card, None).unwrap().entries[1..3]
            .iter()
            .map(|e| e.written_at)
            .collect();
        assert_eq!(written, [NOW + 3, NOW + 1]);
    }

    #[test]
    fn deleting_keeps_a_tombstone_only_once_synced() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let local = save_entry(&conn, &card, None, &fields("never sent"), w(NOW)).unwrap();
        let synced = save_entry(&conn, &card, None, &fields("sent"), w(NOW)).unwrap();
        conn.execute(
            "UPDATE journal_entries SET revision = 3, dirty = 0 WHERE id = ?1",
            [&synced],
        )
        .unwrap();
        delete_entry(&conn, &card, (&local, seen(&conn, &local)), w(NOW + 1)).unwrap();
        delete_entry(&conn, &card, (&synced, seen(&conn, &synced)), w(NOW + 2)).unwrap();
        assert!(view(&conn, &card, None).unwrap().entries.is_empty());
        assert_eq!(rows(&conn, "journal_entries"), 1);
        let tomb: (String, i64, i64, i64) = conn
            .query_row(
                "SELECT id, deleted_at, edited_at, dirty FROM journal_entries",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(tomb, (synced.clone(), NOW + 2, NOW + 2, 1));
        // A tombstone can be neither edited nor deleted again.
        assert_eq!(
            msg_of(
                delete_entry(&conn, &card, (&synced, seen(&conn, &synced)), w(NOW + 3))
                    .unwrap_err()
            ),
            "journalEntryGone"
        );
        assert_eq!(
            msg_of(
                save_entry(
                    &conn,
                    &card,
                    Some((&synced, seen(&conn, &synced))),
                    &fields("x"),
                    w(NOW + 3)
                )
                .unwrap_err()
            ),
            "journalEntryGone"
        );
    }

    #[test]
    fn one_review_per_card_and_the_others_are_read_only() {
        let (_tmp, conn) = db();
        // A review on the GOG copy from before it merged with Steam.
        let old = save_review(&conn, &keys(&["gog-9"]), None, &review("gog"), w(NOW)).unwrap();
        let card = keys(&["steam-1", "gog-9"]);
        let v = view(&conn, &card, None).unwrap();
        assert!(v.review.is_none());
        assert_eq!(v.others[0].id, old);

        let mut f = ReviewFields {
            title: Some("Best of the trilogy".into()),
            rating: Some(8.96),
            status: ReviewStatus::Published,
            ..review("steam")
        };
        let id = save_review(&conn, &card, None, &f, w(NOW + 1)).unwrap();
        let v = view(&conn, &card, None).unwrap();
        let r = v.review.unwrap();
        assert_eq!(
            (r.id.as_str(), r.rating, r.published_at),
            (id.as_str(), Some(9.0), Some(NOW + 1))
        );
        assert_eq!(v.others.len(), 1);
        assert_eq!(
            msg_of(save_review(&conn, &card, None, &f, w(NOW + 2)).unwrap_err()),
            "reviewExists"
        );
        // The other key's review can't be edited or deleted from this card.
        assert_eq!(
            msg_of(
                save_review(
                    &conn,
                    &card,
                    Some((&old, seen(&conn, &old))),
                    &f,
                    w(NOW + 2)
                )
                .unwrap_err()
            ),
            "reviewGone"
        );
        assert_eq!(
            msg_of(delete_review(&conn, &card, (&old, seen(&conn, &old)), w(NOW + 2)).unwrap_err()),
            "reviewGone"
        );

        // Publishing again keeps the first publish time; a draft has none.
        f.body = "edited".into();
        save_review(&conn, &card, Some((&id, seen(&conn, &id))), &f, w(NOW + 3)).unwrap();
        assert_eq!(
            view(&conn, &card, None)
                .unwrap()
                .review
                .unwrap()
                .published_at,
            Some(NOW + 1)
        );
        f.status = ReviewStatus::Draft;
        f.rating = None;
        save_review(&conn, &card, Some((&id, seen(&conn, &id))), &f, w(NOW + 4)).unwrap();
        let r = view(&conn, &card, None).unwrap().review.unwrap();
        assert_eq!(
            (r.published_at, r.rating, r.edited_at),
            (None, None, NOW + 4)
        );

        // Once deleted, a new one can be written.
        delete_review(&conn, &card, (&id, seen(&conn, &id)), w(NOW + 5)).unwrap();
        assert!(view(&conn, &card, None).unwrap().review.is_none());
        save_review(&conn, &card, None, &review("again"), w(NOW + 6)).unwrap();
        assert_eq!(
            view(&conn, &card, None).unwrap().review.unwrap().body,
            "again"
        );
    }

    #[test]
    fn a_synced_review_keeps_a_tombstone() {
        let (_tmp, conn) = db();
        let card = keys(&["custom-1"]);
        let id = save_review(&conn, &card, None, &review("x"), w(NOW)).unwrap();
        conn.execute("UPDATE reviews SET revision = 1, dirty = 0", [])
            .unwrap();
        delete_review(&conn, &card, (&id, seen(&conn, &id)), w(NOW + 1)).unwrap();
        assert!(view(&conn, &card, None).unwrap().review.is_none());
        let dirty: i64 = conn
            .query_row(
                "SELECT dirty FROM reviews WHERE deleted_at = ?1",
                [NOW + 1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dirty, 1);
    }

    #[test]
    fn bad_fields_are_refused_with_a_message() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let now_s = NOW / 1000;
        let bad: [(EntryFields, &str); 7] = [
            (fields(" \n "), "writeSomething"),
            (fields(&"a".repeat(ENTRY_BODY_MAX + 1)), "bodyTooLong"),
            (
                EntryFields {
                    title: Some("t".repeat(TITLE_MAX + 1)),
                    ..fields("x")
                },
                "titleTooLong",
            ),
            (
                EntryFields {
                    // 41 characters, 82 UTF-16 code units.
                    mood: Some("😀".repeat(41)),
                    ..fields("x")
                },
                "moodTooLong",
            ),
            (
                EntryFields {
                    duration_minutes: Some(-1),
                    ..fields("x")
                },
                "durationOutOfRange",
            ),
            (
                EntryFields {
                    played_at: Some(now_s + 2 * DAY),
                    ..fields("x")
                },
                "playedOnOutOfRange",
            ),
            (
                EntryFields {
                    played_at: Some(FIRST_DAY - 1),
                    ..fields("x")
                },
                "playedOnOutOfRange",
            ),
        ];
        for (f, code) in bad {
            assert_eq!(
                msg_of(save_entry(&conn, &card, None, &f, w(NOW)).unwrap_err()),
                code
            );
        }
        let ok = EntryFields {
            mood: Some("😀".repeat(40)),
            duration_minutes: Some(DURATION_MAX),
            played_at: Some(now_s + 3600),
            ..fields("x")
        };
        save_entry(&conn, &card, None, &ok, w(NOW)).unwrap();
        for r in [-0.1, 10.1, f64::NAN] {
            let f = ReviewFields {
                rating: Some(r),
                ..review("x")
            };
            assert_eq!(
                msg_of(save_review(&conn, &card, None, &f, w(NOW)).unwrap_err()),
                "ratingOutOfRange"
            );
        }
        assert_eq!(rows(&conn, "reviews"), 0);
    }

    #[test]
    fn a_save_or_delete_of_what_changed_meanwhile_is_refused() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let id = save_entry(&conn, &card, None, &fields("shown"), w(NOW)).unwrap();
        let shown = seen(&conn, &id);
        // A pull stored Game Journal's text after the editor opened.
        pull(&conn, "journal_entries", &id, 2, "from the web");
        assert_eq!(
            msg_of(
                save_entry(
                    &conn,
                    &card,
                    Some((&id, shown)),
                    &fields("mine"),
                    w(NOW + 9)
                )
                .unwrap_err()
            ),
            "editedMeanwhile"
        );
        assert_eq!(
            msg_of(delete_entry(&conn, &card, (&id, shown), w(NOW + 9)).unwrap_err()),
            "changedBeforeDelete"
        );
        assert_eq!(
            view(&conn, &card, None).unwrap().entries[0].body,
            "from the web"
        );
        let fresh = seen(&conn, &id);
        save_entry(
            &conn,
            &card,
            Some((&id, fresh)),
            &fields("mine"),
            w(NOW + 9),
        )
        .unwrap();
        assert_eq!(view(&conn, &card, None).unwrap().entries[0].body, "mine");

        let r = save_review(&conn, &card, None, &review("shown"), w(NOW)).unwrap();
        let shown = seen(&conn, &r);
        pull(&conn, "reviews", &r, 2, "from the web");
        assert_eq!(
            msg_of(
                save_review(&conn, &card, Some((&r, shown)), &review("x"), w(NOW + 9)).unwrap_err()
            ),
            "editedMeanwhile"
        );
        assert_eq!(
            msg_of(delete_review(&conn, &card, (&r, shown), w(NOW + 9)).unwrap_err()),
            "changedBeforeDelete"
        );
    }

    #[test]
    fn a_pulled_change_with_the_same_edit_time_still_refuses_a_stale_save() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let id = "0b7e2f4c-1d2a-4c3b-8e9f-000000000001";
        pull(&conn, "journal_entries", id, 1, "shown");
        let shown = seen(&conn, id);
        // The same `editedAt`, a new revision.
        pull(&conn, "journal_entries", id, 2, "from the web");
        assert_eq!(
            msg_of(
                save_entry(&conn, &card, Some((id, shown)), &fields("mine"), w(NOW + 9))
                    .unwrap_err()
            ),
            "editedMeanwhile"
        );
        assert_eq!(
            msg_of(delete_entry(&conn, &card, (id, shown), w(NOW + 9)).unwrap_err()),
            "changedBeforeDelete"
        );
    }

    #[test]
    fn signed_in_only_this_accounts_and_unsynced_rows_are_in_reach() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let a = |now_ms| Writer {
            scope: Some("a"),
            now_ms,
        };
        let theirs = save_review(&conn, &card, None, &review("b's"), w(NOW)).unwrap();
        let entry = save_entry(&conn, &card, None, &fields("b's"), w(NOW)).unwrap();
        conn.execute("UPDATE reviews SET scope = 'b'", []).unwrap();
        conn.execute("UPDATE journal_entries SET scope = 'b'", [])
            .unwrap();
        let v = view(&conn, &card, Some("a")).unwrap();
        assert!(v.entries.is_empty() && v.review.is_none() && v.others.is_empty());
        assert_eq!(
            msg_of(
                save_entry(
                    &conn,
                    &card,
                    Some((&entry, seen(&conn, &entry))),
                    &fields("x"),
                    a(NOW + 1)
                )
                .unwrap_err()
            ),
            "journalEntryGone"
        );
        assert_eq!(
            msg_of(
                delete_review(&conn, &card, (&theirs, seen(&conn, &theirs)), a(NOW + 1))
                    .unwrap_err()
            ),
            "reviewGone"
        );
        // Account b's review doesn't block a's own, which is written for a.
        let mine = save_review(&conn, &card, None, &review("a's"), a(NOW + 2)).unwrap();
        let scope: Option<String> = conn
            .query_row("SELECT scope FROM reviews WHERE id = ?1", [&mine], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(scope.as_deref(), Some("a"));
        assert_eq!(
            view(&conn, &card, Some("a")).unwrap().review.unwrap().id,
            mine
        );
        // Signed out, all show; the newer review is the editable one.
        let v = view(&conn, &card, None).unwrap();
        assert_eq!(
            (v.review.unwrap().id, v.others[0].id.clone()),
            (mine, theirs)
        );
        assert_eq!(v.entries.len(), 1);
    }

    #[test]
    fn a_day_played_before_2000_is_kept() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        // 1998-11-21.
        let day = 911_606_400;
        let f = EntryFields {
            played_at: Some(day + 3600),
            ..fields("Ocarina, first time")
        };
        save_entry(&conn, &card, None, &f, w(NOW)).unwrap();
        assert_eq!(
            view(&conn, &card, None).unwrap().entries[0].played_at,
            Some(day)
        );
    }

    fn form(body: &str, spoilers: bool, private: bool) -> EntryForm {
        EntryForm {
            body: body.into(),
            spoilers,
            private,
            played_at: Some(1_795_960_000),
            duration_minutes: Some(80),
        }
    }

    #[test]
    fn an_edit_keeps_what_the_form_does_not_show() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let full = EntryFields {
            title: Some("Nameless King".into()),
            played_at: Some(1_795_000_000),
            duration_minutes: Some(130),
            mood: Some("tired".into()),
            spoiler_level: SpoilerLevel::Minor,
            visibility: Visibility::Unlisted,
            ..fields("old")
        };
        let id = save_entry(&conn, &card, None, &full, w(NOW)).unwrap();
        let edit = |f: &EntryForm, now| {
            let fields = entry_fields(&conn, Some(&id), f).unwrap();
            save_entry(&conn, &card, Some((&id, seen(&conn, &id))), &fields, w(now)).unwrap();
            view(&conn, &card, None).unwrap().entries.remove(0)
        };
        // Toggles left as shown: Minor and Unlisted stay.
        let e = edit(&form("new", true, false), NOW + 1);
        assert_eq!(e.body, "new");
        assert_eq!(
            (
                e.title.as_deref(),
                e.mood.as_deref(),
                e.duration_minutes,
                e.played_at
            ),
            (
                Some("Nameless King"),
                Some("tired"),
                Some(130),
                Some(1_794_960_000)
            )
        );
        assert_eq!(
            (e.spoiler_level, e.visibility),
            (SpoilerLevel::Minor, Visibility::Unlisted)
        );
        // Flipped: no spoilers, private.
        let e = edit(&form("new", false, true), NOW + 2);
        assert_eq!(
            (e.spoiler_level, e.visibility),
            (SpoilerLevel::None, Visibility::Private)
        );
        assert_eq!(e.title.as_deref(), Some("Nameless King"));
        let e = edit(&form("new", true, false), NOW + 3);
        assert_eq!(
            (e.spoiler_level, e.visibility),
            (SpoilerLevel::Major, Visibility::Public)
        );
        assert_eq!(
            msg_of(entry_fields(&conn, Some("gone"), &form("x", false, true)).unwrap_err()),
            "journalEntryGone"
        );
    }

    #[test]
    fn the_last_session_counts_only_when_it_just_ended() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1", "epic-A"]);
        let now = NOW / 1000;
        assert_eq!(last_session(&conn, &card, now).unwrap(), None);
        // Ended 13 h ago: too old.
        crate::cache::db::add_session(&conn, "epic-A", now - 13 * 3600 - 600, 600).unwrap();
        assert_eq!(last_session(&conn, &card, now).unwrap(), None);
        // 1 h 20 min, ended 2 h ago, on another copy of the card.
        crate::cache::db::add_session(&conn, "steam-1", now - 2 * 3600 - 4800, 4800).unwrap();
        crate::cache::db::add_session(&conn, "gog-9", now - 60, 600).unwrap();
        assert_eq!(last_session(&conn, &card, now).unwrap(), Some(80));
        assert_eq!(last_session(&conn, &card, now + 11 * 3600).unwrap(), None);
    }

    #[test]
    fn a_new_entry_saves_the_time_played_the_composer_showed() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        // No session recorded here: the shown time is what is saved, not a fresh lookup.
        let f = entry_fields(&conn, None, &form("x", false, true)).unwrap();
        assert_eq!(
            (
                f.title.clone(),
                f.mood.clone(),
                f.duration_minutes,
                f.played_at,
                f.spoiler_level,
                f.visibility
            ),
            (
                None,
                None,
                Some(80),
                Some(1_795_960_000),
                SpoilerLevel::None,
                Visibility::Private
            )
        );
        save_entry(&conn, &card, None, &f, w(NOW)).unwrap();
        assert_eq!(
            view(&conn, &card, None).unwrap().entries[0].duration_minutes,
            Some(80)
        );
    }

    #[test]
    fn a_review_form_keeps_title_and_rating_and_visibility_follows_publishing() {
        let (_tmp, conn) = db();
        let card = keys(&["steam-1"]);
        let r = |body: &str, published| ReviewForm {
            body: body.into(),
            spoilers: true,
            published,
        };
        let f = review_fields(&conn, None, &r("draft", false)).unwrap();
        assert_eq!(
            (
                f.title.as_deref(),
                f.rating,
                f.visibility,
                f.status,
                f.contains_spoilers
            ),
            (None, None, Visibility::Private, ReviewStatus::Draft, true)
        );
        let id = save_review(
            &conn,
            &card,
            None,
            &ReviewFields {
                title: Some("Old title".into()),
                rating: Some(8.5),
                visibility: Visibility::Unlisted,
                status: ReviewStatus::Published,
                ..review("old")
            },
            w(NOW),
        )
        .unwrap();
        let save = |form: &ReviewForm, now| {
            let fields = review_fields(&conn, Some(&id), form).unwrap();
            save_review(&conn, &card, Some((&id, seen(&conn, &id))), &fields, w(now)).unwrap();
            view(&conn, &card, None).unwrap().review.unwrap()
        };
        let kept = save(&r("still published", true), NOW + 1);
        assert_eq!(
            (kept.title.as_deref(), kept.rating, kept.visibility),
            (Some("Old title"), Some(8.5), Visibility::Unlisted)
        );
        let draft = save(&r("draft", false), NOW + 2);
        assert_eq!(
            (draft.status, draft.visibility),
            (ReviewStatus::Draft, Visibility::Private)
        );
        let published = save(&r("published", true), NOW + 3);
        assert_eq!(
            (published.status, published.visibility),
            (ReviewStatus::Published, Visibility::Public)
        );
    }

    #[test]
    fn unknown_stored_values_read_safely() {
        assert_eq!(SpoilerLevel::parse("huge"), SpoilerLevel::Major);
        assert_eq!(Visibility::parse(""), Visibility::Private);
        assert_eq!(ReviewStatus::parse("x"), ReviewStatus::Draft);
        assert_eq!(SpoilerLevel::parse("none"), SpoilerLevel::None);
    }
}
