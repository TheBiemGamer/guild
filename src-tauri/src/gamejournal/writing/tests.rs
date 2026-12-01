//! Journal and review sync against a loopback server and the fake keyring.

use serde_json::{Value, json};

use super::*;
use crate::cache::db;
use crate::cache::journal::{EntryFields, ReviewFields, ReviewStatus, SpoilerLevel, Visibility};
use crate::gamejournal::client::Me;
use crate::gamejournal::testing::{closed_port, reply, serve_on};
use crate::gamejournal::tests::{Test, logged_in, session};

const NOW: i64 = 1_764_000_000_000;
const ID: &str = "0b7e2f4c-1d2a-4c3b-8e9f-000000000001";

struct Setup {
    _dir: tempfile::TempDir,
    session: Test,
    port: u16,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let port = closed_port();
    let credential = logged_in(&session, &format!("http://127.0.0.1:{port}"), "tok");
    let generation = *session.life();
    let me = Me {
        id: "u1".into(),
        username: "smoke2".into(),
        display_name: "Smoke".into(),
        avatar_url: None,
    };
    session.save_profile(generation, &credential.id, &me, None);
    Setup {
        _dir: dir,
        session,
        port,
    }
}

fn strings(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

fn card(keys: &[&str]) -> Card {
    Card {
        key: keys[0].into(),
        keys: strings(keys),
        epic_cover: keys
            .iter()
            .any(|k| k.starts_with("epic-"))
            .then(|| "https://cdn1.epicgames.com/offer/x/box-tall.jpg".into()),
    }
}

fn page(field: &str, records: Value, cursor: &str, more: bool) -> String {
    reply(
        "200 OK",
        "",
        &json!({ field: records, "cursor": cursor, "hasMore": more }).to_string(),
    )
}

fn statuses() -> String {
    page("statuses", json!([]), "s1", false)
}

fn journal(records: Value, cursor: &str) -> String {
    page("entries", records, cursor, false)
}

fn reviews(records: Value, cursor: &str) -> String {
    page("reviews", records, cursor, false)
}

/// A first pull of a feed: the full pull, then its catch-up.
fn full(field: &str, records: Value) -> Vec<String> {
    vec![
        page(field, records, "f1", false),
        page(field, json!([]), "c1", false),
    ]
}

fn entry(id: &str, revision: i64, body: &str, keys: &[&str]) -> Value {
    json!({
        "id": id, "gameId": "g1", "copyKeys": keys, "title": null, "body": body, "playedAt": null,
        "durationMinutes": null, "mood": null, "spoilerLevel": "NONE", "visibility": "PRIVATE", "position": 0,
        "writtenAt": "2025-11-24T16:00:00.000Z", "editedAt": "2025-11-24T16:00:00.000Z", "revision": revision,
        "deletedAt": null
    })
}

fn tombstone(mut record: Value) -> Value {
    record["deletedAt"] = json!("2025-11-24T17:00:00.000Z");
    record
}

fn review(id: &str, revision: i64, body: &str, keys: &[&str]) -> Value {
    json!({
        "id": id, "gameId": "g1", "copyKeys": keys, "title": null, "body": body, "rating": 8.5,
        "containsSpoilers": false, "visibility": "PRIVATE", "status": "DRAFT", "publishedAt": null,
        "editedAt": "2025-11-24T16:00:00.000Z", "revision": revision, "deletedAt": null
    })
}

fn ok(field: &str, record: Value) -> String {
    reply("200 OK", "", &json!({ field: record }).to_string())
}

fn conflict(current: Value) -> String {
    reply(
        "409 Conflict",
        "",
        &json!({ "error": { "code": "conflict", "message": "x" }, "current": current }).to_string(),
    )
}

fn error(status: &str, code: &str, extra: &str) -> String {
    reply(
        status,
        extra,
        &json!({ "error": { "code": code, "message": "x", "reason": "new_games_per_day" } })
            .to_string(),
    )
}

fn body(request: &str) -> Value {
    serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
}

fn line(request: &str) -> &str {
    request.lines().next().unwrap()
}

fn fields(text: &str) -> EntryFields {
    EntryFields {
        title: None,
        body: text.into(),
        played_at: None,
        duration_minutes: None,
        mood: None,
        spoiler_level: SpoilerLevel::None,
        visibility: Visibility::Private,
    }
}

fn review_fields(text: &str) -> ReviewFields {
    ReviewFields {
        title: None,
        body: text.into(),
        rating: Some(7.0),
        contains_spoilers: false,
        visibility: Visibility::Private,
        status: ReviewStatus::Draft,
    }
}

fn w(now_ms: i64) -> journal::Writer<'static> {
    journal::Writer {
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
    .unwrap()
}

/// Keeps one side of a conflict as the panel shows it now.
fn settle(
    conn: &Connection,
    kind: Kind,
    keys: &[String],
    id: &str,
    keep: KeepSide,
) -> Result<(), Error> {
    let shown = local(conn, kind, id)?.and_then(|l| l.conflict?.map(|r| r.revision));
    resolve(conn, kind, keys, id, (keep, shown), None)
}

impl Setup {
    /// One sync with these answers after the empty status feed; returns the requests after it.
    fn sync(&self, cards: Vec<Card>, answers: Vec<String>) -> Vec<String> {
        self.sync_shown(cards, answers).0
    }

    /// `sync`, and whether it said the Journal tab changed.
    fn sync_shown(&self, cards: Vec<Card>, answers: Vec<String>) -> (Vec<String>, bool) {
        let mut all = vec![statuses()];
        all.extend(answers);
        let (_, server) = serve_on(self.port, all);
        let (_, shown) =
            tauri::async_runtime::block_on(self.session.sync(cards, Arc::new(|_, _| true)));
        let mut requests = server.join().unwrap();
        requests.remove(0);
        (requests, shown)
    }

    fn conn(&self) -> Connection {
        db::open(&self.session.db).unwrap()
    }

    fn scope(&self) -> String {
        format!("_test|http://127.0.0.1:{} u1", self.port)
    }

    fn write(&self, keys: &[&str], text: &str) -> String {
        journal::save_entry(&self.conn(), &strings(keys), None, &fields(text), w(NOW)).unwrap()
    }

    fn local(&self, kind: Kind, id: &str) -> Option<Local> {
        local(&self.conn(), kind, id).unwrap()
    }

    fn synced(&self) -> bool {
        self.session.synced_lately().is_some()
    }

    /// An entry as a pull from this account leaves it.
    fn pulled(&self, record: Value, key: &str) {
        let r: Record = serde_json::from_value(record).unwrap();
        journal::store_entry(&self.conn(), &r, key, Some(&self.scope())).unwrap();
    }

    fn view(&self, keys: &[&str]) -> journal::JournalView {
        journal::view(&self.conn(), &strings(keys), None).unwrap()
    }
}

#[test]
fn first_sign_in_uploads_and_a_retry_makes_no_duplicate() {
    let t = setup();
    let id = t.write(&["steam-1", "epic-A"], "Took eleven tries.");
    let cards = || vec![card(&["steam-1", "epic-A"])];
    let mut answers = full("entries", json!([]));
    // The create lands, but its answer never arrives.
    answers.push(String::new());
    let first = t.sync(cards(), answers);
    assert!(first[0].starts_with("GET /api/v1/journal "));
    assert!(first[1].starts_with("GET /api/v1/journal?since=f1 "));
    assert_eq!(
        line(&first[2]),
        format!("PUT /api/v1/journal/{id} HTTP/1.1")
    );
    let sent = body(&first[2]);
    assert_eq!(sent["copyKeys"], json!(["steam-1", "epic-A"]));
    assert_eq!(sent["writtenAt"], json!("2025-11-24T16:00:00Z"));
    assert_eq!(sent["visibility"], json!("PRIVATE"));
    assert!(sent.get("baseRevision").is_none());
    // Not an Epic-only card, and no field Guild doesn't have.
    assert!(sent.get("epicCover").is_none());
    assert!(sent.get("memorableMoment").is_none() && sent.get("position").is_none());
    assert!(!t.synced());

    let mut answers = vec![journal(json!([]), "c2")];
    answers.push(ok(
        "entry",
        entry(&id, 1, "Took eleven tries.", &["steam-1", "epic-A"]),
    ));
    answers.extend(full("reviews", json!([])));
    let second = t.sync(cards(), answers);
    assert!(second[0].starts_with("GET /api/v1/journal?since=c1 "));
    // Byte for byte the same write.
    assert_eq!(
        second[1].split("\r\n\r\n").nth(1),
        first[2].split("\r\n\r\n").nth(1)
    );
    let row = t.local(Kind::Journal, &id).unwrap();
    assert_eq!((row.revision, row.dirty, row.sent), (Some(1), false, None));
    assert_eq!(row.scope, Some(t.scope()));
    assert!(t.synced());
}

#[test]
fn a_lost_create_goes_again_before_the_edit_after_it() {
    let t = setup();
    let id = t.write(&["gog-9"], "first");
    let cards = || vec![card(&["gog-9"])];
    let mut answers = full("entries", json!([]));
    answers.push(String::new());
    t.sync(cards(), answers);
    journal::save_entry(
        &t.conn(),
        &strings(&["gog-9"]),
        Some((&id, seen(&t.conn(), &id))),
        &fields("second"),
        w(NOW + 5),
    )
    .unwrap();

    let requests = t.sync(
        cards(),
        vec![
            journal(json!([]), "c2"),
            ok("entry", entry(&id, 1, "first", &["gog-9"])),
            ok("entry", entry(&id, 2, "second", &["gog-9"])),
            reviews(json!([]), "r1"),
            reviews(json!([]), "r2"),
        ],
    );
    let create = body(&requests[1]);
    assert_eq!(
        (create["body"].as_str(), create.get("baseRevision")),
        (Some("first"), None)
    );
    let edit = body(&requests[2]);
    assert_eq!(
        (edit["body"].as_str(), edit["baseRevision"].as_i64()),
        (Some("second"), Some(1))
    );
    assert!(edit.get("writtenAt").is_none());
    let row = t.local(Kind::Journal, &id).unwrap();
    assert_eq!((row.revision, row.dirty), (Some(2), false));
}

#[test]
fn a_stale_base_is_a_conflict_and_either_side_can_be_kept() {
    for keep in [KeepSide::GameJournal, KeepSide::ThisPc] {
        let t = setup();
        t.pulled(entry(ID, 1, "old", &["steam-1"]), "steam-1");
        journal::save_entry(
            &t.conn(),
            &strings(&["steam-1"]),
            Some((ID, seen(&t.conn(), ID))),
            &fields("mine"),
            w(NOW),
        )
        .unwrap();
        let cards = || vec![card(&["steam-1"])];
        let mut answers = full("entries", json!([]));
        answers.push(conflict(entry(ID, 2, "theirs", &["steam-1"])));
        answers.extend(full("reviews", json!([])));
        let requests = t.sync(cards(), answers);
        assert_eq!(body(&requests[2])["baseRevision"], json!(1));
        let v = t.view(&["steam-1"]);
        let c = v.entries[0].conflict.clone().unwrap();
        assert_eq!(c.theirs.unwrap().body, "theirs");
        assert_eq!(v.entries[0].body, "mine");
        assert!(!t.synced());

        // A later pull doesn't overwrite it either; the conflict follows Game Journal's newest.
        t.sync(
            cards(),
            vec![
                journal(json!([entry(ID, 3, "newer", &["steam-1"])]), "c2"),
                reviews(json!([]), "r3"),
            ],
        );
        let v = t.view(&["steam-1"]);
        assert_eq!(v.entries[0].body, "mine");
        assert_eq!(
            v.entries[0].conflict.clone().unwrap().theirs.unwrap().body,
            "newer"
        );

        settle(&t.conn(), Kind::Journal, &strings(&["steam-1"]), ID, keep).unwrap();
        match keep {
            KeepSide::GameJournal => {
                let row = t.local(Kind::Journal, ID).unwrap();
                assert_eq!(
                    (row.revision, row.dirty, row.conflict.is_none()),
                    (Some(3), false, true)
                );
                assert_eq!(t.view(&["steam-1"]).entries[0].body, "newer");
            }
            KeepSide::ThisPc => {
                let requests = t.sync(
                    cards(),
                    vec![
                        journal(json!([]), "c3"),
                        ok("entry", entry(ID, 4, "mine", &["steam-1"])),
                        reviews(json!([]), "r4"),
                    ],
                );
                let sent = body(&requests[1]);
                assert_eq!(
                    (sent["body"].as_str(), sent["baseRevision"].as_i64()),
                    (Some("mine"), Some(3))
                );
                assert_eq!(t.local(Kind::Journal, ID).unwrap().revision, Some(4));
                assert!(t.synced());
            }
        }
    }
}

#[test]
fn a_review_written_on_both_sides_takes_game_journals_id() {
    let t = setup();
    let mine = journal::save_review(
        &t.conn(),
        &strings(&["steam-1"]),
        None,
        &review_fields("mine"),
        w(NOW),
    )
    .unwrap();
    let cards = || vec![card(&["steam-1"])];
    let theirs = "c1x2y3z4w5v6u7t8s9r0q1p2";
    let mut answers = full("entries", json!([]));
    answers.extend(full("reviews", json!([])));
    answers.push(conflict(review(theirs, 2, "web", &["steam-1"])));
    let requests = t.sync(cards(), answers);
    assert_eq!(line(&requests[4]), "PUT /api/v1/reviews/steam-1 HTTP/1.1");
    let sent = body(&requests[4]);
    // The review's own rating is no longer sent, so Game Journal keeps the stored one.
    assert_eq!(sent["id"].as_str(), Some(mine.as_str()));
    assert!(sent.get("rating").is_none(), "{sent}");
    assert!(t.local(Kind::Review, &mine).is_none());
    let v = t.view(&["steam-1"]);
    let r = v.review.unwrap();
    assert_eq!((r.id.as_str(), r.body.as_str()), (theirs, "mine"));
    assert_eq!(r.conflict.unwrap().theirs.unwrap().body, "web");

    settle(
        &t.conn(),
        Kind::Review,
        &strings(&["steam-1"]),
        theirs,
        KeepSide::ThisPc,
    )
    .unwrap();
    let requests = t.sync(
        cards(),
        vec![
            journal(json!([]), "c2"),
            reviews(json!([]), "r2"),
            ok("review", review(theirs, 3, "mine", &["steam-1"])),
        ],
    );
    let sent = body(&requests[2]);
    assert_eq!(
        (sent["id"].as_str(), sent["baseRevision"].as_i64()),
        (Some(theirs), Some(2))
    );
    assert!(t.synced());
}

#[test]
fn a_review_from_before_a_merge_becomes_the_cards_own() {
    let t = setup();
    let id = journal::save_review(
        &t.conn(),
        &strings(&["epic-A"]),
        None,
        &review_fields("epic"),
        w(NOW),
    )
    .unwrap();
    let merged = || vec![card(&["steam-1", "epic-A"])];
    assert!(t.view(&["steam-1", "epic-A"]).review.is_none());
    let mut answers = full("entries", json!([]));
    answers.extend(full("reviews", json!([])));
    answers.push(ok("review", review(&id, 1, "epic", &["steam-1", "epic-A"])));
    let requests = t.sync(merged(), answers);
    // Created on the card's target game; no Epic cover, as the card has a Steam copy.
    assert_eq!(line(&requests[4]), "PUT /api/v1/reviews/steam-1 HTTP/1.1");
    assert!(body(&requests[4]).get("epicCover").is_none());
    assert_eq!(t.view(&["steam-1", "epic-A"]).review.unwrap().id, id);
}

#[test]
fn an_epic_only_card_sends_its_cover_with_the_first_write() {
    let t = setup();
    let id = t.write(&["epic-A"], "x");
    let mut answers = full("entries", json!([]));
    answers.push(ok("entry", entry(&id, 1, "x", &["epic-A"])));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(vec![card(&["epic-A"])], answers);
    assert_eq!(
        body(&requests[2])["epicCover"],
        json!("https://cdn1.epicgames.com/offer/x/box-tall.jpg")
    );
}

#[test]
fn deletes_reach_the_other_side() {
    let t = setup();
    t.pulled(entry(ID, 2, "gone here", &["steam-1"]), "steam-1");
    let other = "0b7e2f4c-1d2a-4c3b-8e9f-000000000002";
    t.pulled(entry(other, 1, "gone there", &["steam-1"]), "steam-1");
    journal::delete_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        (ID, seen(&t.conn(), ID)),
        w(NOW),
    )
    .unwrap();
    let mut answers = vec![
        page(
            "entries",
            json!([tombstone(entry(other, 2, "gone there", &["steam-1"]))]),
            "f1",
            false,
        ),
        page("entries", json!([]), "c1", false),
    ];
    answers.push(ok(
        "entry",
        tombstone(entry(ID, 3, "gone here", &["steam-1"])),
    ));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(vec![card(&["steam-1"])], answers);
    assert_eq!(
        line(&requests[2]),
        format!(
            "DELETE /api/v1/journal/{ID}?baseRevision=2&editedAt=2025-11-24T16:00:00Z HTTP/1.1"
        )
    );
    assert!(t.local(Kind::Journal, ID).is_none());
    assert!(t.local(Kind::Journal, other).is_none());
    assert!(t.synced());
}

#[test]
fn an_expired_cursor_pulls_everything_and_sweeps_only_after_the_catch_up() {
    let t = setup();
    let kept = "0b7e2f4c-1d2a-4c3b-8e9f-00000000000a";
    let purged = "0b7e2f4c-1d2a-4c3b-8e9f-00000000000b";
    let edited = "0b7e2f4c-1d2a-4c3b-8e9f-00000000000c";
    for id in [kept, purged, edited] {
        t.pulled(entry(id, 1, id, &["steam-1"]), "steam-1");
    }
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((edited, seen(&t.conn(), edited))),
        &fields("pending"),
        w(NOW),
    )
    .unwrap();
    {
        let conn = t.conn();
        save_feed(
            &conn,
            Kind::Journal,
            &Feed {
                scope: t.scope(),
                cursor: Some("old".into()),
                sweep: None,
            },
        )
        .unwrap();
    }
    let cards = || vec![card(&["steam-1"])];
    // The full pull's first page comes, then the connection drops.
    let requests = t.sync(
        cards(),
        vec![
            error("410 Gone", "cursor_expired", ""),
            page(
                "entries",
                json!([entry(kept, 1, kept, &["steam-1"])]),
                "p1",
                true,
            ),
            String::new(),
        ],
    );
    assert!(requests[0].starts_with("GET /api/v1/journal?since=old "));
    assert!(requests[1].starts_with("GET /api/v1/journal "));
    assert!(
        t.local(Kind::Journal, purged).is_some(),
        "no sweep before the pull ends"
    );

    let mut answers = vec![
        page("entries", json!([]), "p2", false),
        // The catch-up must also end before the sweep.
        page("entries", json!([]), "c1", true),
        page("entries", json!([]), "c2", false),
    ];
    // The pending edit was never in Game Journal's answer, so it stays and goes up, as a purged record's edit.
    answers.push(error("404 Not Found", "not_found", ""));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(cards(), answers);
    assert!(requests[0].starts_with("GET /api/v1/journal?since=p1 "));
    assert!(t.local(Kind::Journal, kept).is_some());
    assert!(t.local(Kind::Journal, purged).is_none());
    let pending = t.local(Kind::Journal, edited).unwrap();
    assert_eq!(pending.conflict, Some(None));
    let c = t
        .view(&["steam-1"])
        .entries
        .into_iter()
        .find(|e| e.id == edited)
        .unwrap();
    assert_eq!(
        (c.body.as_str(), c.conflict.unwrap().theirs),
        ("pending", None)
    );

    // "This PC" writes it again under a new id.
    settle(
        &t.conn(),
        Kind::Journal,
        &strings(&["steam-1"]),
        edited,
        KeepSide::ThisPc,
    )
    .unwrap();
    assert!(t.local(Kind::Journal, edited).is_none());
    let again = t
        .view(&["steam-1"])
        .entries
        .into_iter()
        .find(|e| e.body == "pending")
        .unwrap();
    assert_ne!(again.id, edited);
    assert!(
        t.local(Kind::Journal, &again.id)
            .unwrap()
            .revision
            .is_none()
    );
}

#[test]
fn an_equal_revision_applies_only_when_nothing_waits() {
    let t = setup();
    t.pulled(entry(ID, 3, "same", &["epic-A"]), "epic-A");
    let other = "0b7e2f4c-1d2a-4c3b-8e9f-000000000002";
    t.pulled(entry(other, 3, "mine", &["epic-B"]), "epic-B");
    journal::save_entry(
        &t.conn(),
        &strings(&["epic-B"]),
        Some((other, seen(&t.conn(), other))),
        &fields("edited"),
        w(NOW),
    )
    .unwrap();
    // Regrouped on Game Journal: the same revisions, new copy keys.
    let mut answers = full(
        "entries",
        json!([
            entry(ID, 3, "same", &["steam-1", "epic-A"]),
            entry(other, 3, "mine", &["steam-2", "epic-B"])
        ]),
    );
    answers.push(ok(
        "entry",
        entry(other, 4, "edited", &["steam-2", "epic-B"]),
    ));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(
        vec![card(&["steam-1", "epic-A"]), card(&["epic-B"])],
        answers,
    );
    assert_eq!(t.local(Kind::Journal, ID).unwrap().key, "steam-1");
    assert_eq!(body(&requests[2])["baseRevision"], json!(3));
    assert_eq!(t.local(Kind::Journal, other).unwrap().key, "epic-B");
}

#[test]
fn another_accounts_rows_are_never_sent() {
    let t = setup();
    t.write(&["steam-1"], "another account's");
    t.conn()
        .execute(
            "UPDATE journal_entries SET scope = 'other', revision = 1",
            [],
        )
        .unwrap();
    t.write(&["custom-1"], "never syncs");
    let mut answers = full("entries", json!([entry(ID, 1, "pulled", &["steam-2"])]));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(vec![card(&["steam-1"])], answers);
    assert!(
        requests
            .iter()
            .all(|r| !r.starts_with("PUT") && !r.starts_with("DELETE"))
    );
    assert_eq!(t.local(Kind::Journal, ID).unwrap().scope, Some(t.scope()));
    assert!(t.synced());
}

#[test]
fn a_spent_new_game_budget_keeps_the_write_pending() {
    let t = setup();
    let id = t.write(&["steam-1"], "x");
    let cards = || vec![card(&["steam-1"])];
    let mut answers = full("entries", json!([]));
    answers.push(error(
        "429 Too Many Requests",
        "rate_limited",
        "Retry-After: 3600\r\n",
    ));
    answers.extend(full("reviews", json!([])));
    let first = t.sync(cards(), answers);
    let row = t.local(Kind::Journal, &id).unwrap();
    assert!(row.sent.is_some() && row.dirty);
    assert!(!t.synced());
    // Held until Retry-After: the next sync doesn't send it.
    let second = t.sync(
        cards(),
        vec![journal(json!([]), "c2"), reviews(json!([]), "r2")],
    );
    assert_eq!(second.len(), 2);
    assert!(!t.synced());
    // When it goes, it is the same write.
    t.session.writing.held.lock().unwrap().clear();
    let third = t.sync(
        cards(),
        vec![
            journal(json!([]), "c3"),
            ok("entry", entry(&id, 1, "x", &["steam-1"])),
            reviews(json!([]), "r3"),
        ],
    );
    assert_eq!(
        third[1].split("\r\n\r\n").nth(1),
        first[2].split("\r\n\r\n").nth(1)
    );
    assert!(t.synced());
}

#[test]
fn a_synced_delete_answered_not_found_is_done() {
    let t = setup();
    t.pulled(entry(ID, 1, "x", &["steam-1"]), "steam-1");
    journal::delete_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        (ID, seen(&t.conn(), ID)),
        w(NOW),
    )
    .unwrap();
    let mut answers = full("entries", json!([]));
    answers.push(error("404 Not Found", "not_found", ""));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    assert!(t.local(Kind::Journal, ID).is_none());
    assert!(t.synced());
}

#[test]
fn a_delete_after_a_lost_create_keeps_a_tombstone_and_deletes_there() {
    let t = setup();
    let id = t.write(&["steam-1"], "x");
    let cards = || vec![card(&["steam-1"])];
    let mut answers = full("entries", json!([]));
    answers.push(String::new());
    t.sync(cards(), answers);
    journal::delete_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        (&id, seen(&t.conn(), &id)),
        w(NOW + 1),
    )
    .unwrap();
    assert!(t.local(Kind::Journal, &id).is_some());
    let requests = t.sync(
        cards(),
        vec![
            journal(json!([]), "c2"),
            ok("entry", entry(&id, 1, "x", &["steam-1"])),
            ok("entry", tombstone(entry(&id, 2, "x", &["steam-1"]))),
            reviews(json!([]), "r1"),
            reviews(json!([]), "r2"),
        ],
    );
    assert!(requests[1].starts_with("PUT "));
    assert!(requests[2].starts_with(&format!("DELETE /api/v1/journal/{id}?baseRevision=1&")));
    assert!(t.local(Kind::Journal, &id).is_none());
}

#[test]
#[ignore = "needs a local Game Journal: GAMEJOURNAL_LIVE=http://localhost:3100 and GAMEJOURNAL_LIVE_TOKEN"]
fn live_journal_and_reviews_between_two_pcs() {
    let server = std::env::var("GAMEJOURNAL_LIVE").unwrap();
    let token = std::env::var("GAMEJOURNAL_LIVE_TOKEN").unwrap();
    let host = reqwest::Url::parse(&server).unwrap();
    assert!(
        matches!(host.host_str(), Some("localhost" | "127.0.0.1")),
        "only a local server"
    );
    let pc = || {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        logged_in(&session, &server, &token);
        tauri::async_runtime::block_on(session.refresh());
        assert!(!session.known_logged_out(), "no profile");
        (dir, session)
    };
    let (_a_dir, a) = pc();
    let (_b_dir, b) = pc();
    let conn = |s: &Test| db::open(&s.db).unwrap();
    let n = crate::library::unix_now() % 1_000_000;
    let steam = format!("steam-98{n:06}");
    let gog = format!("gog-97{n:06}");
    let cards = || vec![card(&[&steam]), card(&[&gog])];
    let sync = |s: &Test| {
        tauri::async_runtime::block_on(s.sync(cards(), Arc::new(|_, _| true)));
    };
    let view = |s: &Test, key: &str| journal::view(&conn(s), &strings(&[key]), None).unwrap();
    let now = crate::library::unix_now() * 1000;

    // PC a writes offline, then both uploads go up; PC b pulls them.
    let id = journal::save_entry(
        &conn(&a),
        &strings(&[&steam]),
        None,
        &fields("from a"),
        w(now),
    )
    .unwrap();
    journal::save_review(
        &conn(&a),
        &strings(&[&steam]),
        None,
        &review_fields("a's review"),
        w(now),
    )
    .unwrap();
    sync(&a);
    assert!(a.synced_lately().is_some());
    assert_eq!(
        local(&conn(&a), Kind::Journal, &id)
            .unwrap()
            .unwrap()
            .revision,
        Some(1)
    );
    sync(&b);
    assert_eq!(view(&b, &steam).entries[0].body, "from a");
    assert_eq!(view(&b, &steam).review.unwrap().body, "a's review");

    // A retried create is answered with the stored entry, not a second one.
    let client = Client::new(
        &server,
        Some(crate::gamejournal::client::Token::new(token.clone())),
    )
    .unwrap();
    let retry_id = journal::new_id(&conn(&a)).unwrap();
    let put = json!({ "copyKeys": [steam], "editedAt": iso_ms(now), "writtenAt": iso_ms(now), "body": "twice" })
        .to_string();
    let path = format!("/api/v1/journal/{retry_id}");
    let first =
        tauri::async_runtime::block_on(client.write(Method::PUT, &path, Some(&put))).unwrap();
    let second =
        tauri::async_runtime::block_on(client.write(Method::PUT, &path, Some(&put))).unwrap();
    assert_eq!((first.revision, second.revision), (1, 1));
    sync(&a);
    assert_eq!(
        view(&a, &steam)
            .entries
            .iter()
            .filter(|e| e.body == "twice")
            .count(),
        1
    );

    // Both edit the entry: b first, so a's edit meets a newer revision.
    journal::save_entry(
        &conn(&b),
        &strings(&[&steam]),
        Some((&id, seen(&conn(&b), &id))),
        &fields("b edit"),
        w(now + 1000),
    )
    .unwrap();
    sync(&b);
    journal::save_entry(
        &conn(&a),
        &strings(&[&steam]),
        Some((&id, seen(&conn(&a), &id))),
        &fields("a edit"),
        w(now + 2000),
    )
    .unwrap();
    sync(&a);
    let e = view(&a, &steam)
        .entries
        .into_iter()
        .find(|e| e.id == id)
        .unwrap();
    assert_eq!(
        (
            e.body.as_str(),
            e.conflict.unwrap().theirs.unwrap().body.as_str()
        ),
        ("a edit", "b edit")
    );
    settle(
        &conn(&a),
        Kind::Journal,
        &strings(&[&steam]),
        &id,
        KeepSide::ThisPc,
    )
    .unwrap();
    sync(&a);
    sync(&b);
    let e = view(&b, &steam)
        .entries
        .into_iter()
        .find(|e| e.id == id)
        .unwrap();
    assert_eq!((e.body.as_str(), e.conflict), ("a edit", None));

    // A review written on both PCs for one game: b's is re-keyed to a's and b keeps Game Journal's.
    journal::save_review(
        &conn(&a),
        &strings(&[&gog]),
        None,
        &review_fields("gog on a"),
        w(now),
    )
    .unwrap();
    journal::save_review(
        &conn(&b),
        &strings(&[&gog]),
        None,
        &review_fields("gog on b"),
        w(now),
    )
    .unwrap();
    sync(&a);
    let theirs = view(&a, &gog).review.unwrap().id;
    // b's pull brings a's review first; its own create then meets it.
    sync(&b);
    let r = view(&b, &gog).review.unwrap();
    assert_eq!(r.id, theirs);
    assert_eq!(r.conflict.clone().unwrap().theirs.unwrap().body, "gog on a");
    settle(
        &conn(&b),
        Kind::Review,
        &strings(&[&gog]),
        &theirs,
        KeepSide::GameJournal,
    )
    .unwrap();
    assert_eq!(view(&b, &gog).review.unwrap().body, "gog on a");
    assert_eq!(view(&b, &gog).others.len(), 0);

    // A delete on b reaches a.
    journal::delete_entry(
        &conn(&b),
        &strings(&[&steam]),
        (&id, seen(&conn(&b), &id)),
        w(now + 3000),
    )
    .unwrap();
    sync(&b);
    sync(&a);
    assert!(view(&a, &steam).entries.iter().all(|e| e.id != id));

    // A cursor the server can't read: everything is pulled again, and nothing synced is lost.
    {
        let c = conn(&a);
        let scope = a.scope(&a.credential().unwrap().unwrap()).unwrap();
        let mut f = feed(&c, Kind::Journal, &scope).unwrap();
        f.cursor = Some("bogus.cursor".into());
        save_feed(&c, Kind::Journal, &f).unwrap();
    }
    sync(&a);
    assert!(view(&a, &steam).entries.iter().any(|e| e.body == "twice"));
    assert!(a.synced_lately().is_some());
}

#[test]
fn a_row_written_for_one_account_never_goes_to_another() {
    let t = setup();
    let other = journal::Writer {
        scope: Some("_test|http://127.0.0.1:1 someone-else"),
        now_ms: NOW,
    };
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        None,
        &fields("a's"),
        other,
    )
    .unwrap();
    let mut answers = full("entries", json!([]));
    answers.extend(full("reviews", json!([])));
    let requests = t.sync(vec![card(&["steam-1"])], answers);
    assert!(requests.iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn a_conflict_that_moved_on_is_not_settled_unseen() {
    let t = setup();
    t.pulled(entry(ID, 1, "old", &["steam-1"]), "steam-1");
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((ID, seen(&t.conn(), ID))),
        &fields("mine"),
        w(NOW),
    )
    .unwrap();
    let mut theirs = entry(ID, 2, "theirs", &["steam-1"]);
    theirs["visibility"] = json!("PUBLIC");
    theirs["durationMinutes"] = json!(90);
    let mut answers = full("entries", json!([]));
    answers.push(conflict(theirs));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    let c = t.view(&["steam-1"]).entries[0].conflict.clone().unwrap();
    let shown = c.revision;
    // The panel shows the fields that differ, not only the text.
    let side = c.theirs.unwrap();
    assert_eq!(
        (side.visibility, side.duration_minutes),
        (Visibility::Public, Some(90))
    );
    t.sync(
        vec![card(&["steam-1"])],
        vec![
            journal(json!([entry(ID, 3, "newer", &["steam-1"])]), "c2"),
            reviews(json!([]), "r3"),
        ],
    );
    let keys = strings(&["steam-1"]);
    resolve(
        &t.conn(),
        Kind::Journal,
        &keys,
        ID,
        (KeepSide::GameJournal, shown),
        None,
    )
    .unwrap();
    let v = t.view(&["steam-1"]);
    assert_eq!(v.entries[0].body, "mine");
    assert_eq!(v.entries[0].conflict.clone().unwrap().revision, Some(3));
}

#[test]
fn a_conflict_alone_does_not_wake_the_sync_again() {
    let t = setup();
    t.pulled(entry(ID, 1, "old", &["steam-1"]), "steam-1");
    t.conn()
        .execute("UPDATE journal_entries SET conflict = 'null'", [])
        .unwrap();
    let mut answers = full("entries", json!([]));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    assert!(!t.synced());
    let woken = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_millis(50), t.session.woken())
            .await
            .is_ok()
    });
    assert!(!woken);
}

#[test]
fn a_full_pull_takes_a_lower_revision_on_a_clean_row() {
    let t = setup();
    t.pulled(entry(ID, 5, "before the restore", &["steam-1"]), "steam-1");
    let mut answers = full("entries", json!([entry(ID, 2, "restored", &["steam-1"])]));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    let v = t.view(&["steam-1"]);
    assert_eq!(v.entries[0].body, "restored");
    assert_eq!(t.local(Kind::Journal, ID).unwrap().revision, Some(2));
}

#[test]
fn an_upload_acknowledgement_keeps_the_version_an_editor_opened_with() {
    let t = setup();
    let id = t.write(&["steam-1"], "first");
    let shown = seen(&t.conn(), &id);
    let mut answers = full("entries", json!([]));
    answers.push(ok("entry", entry(&id, 1, "first", &["steam-1"])));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    assert_eq!(t.local(Kind::Journal, &id).unwrap().revision, Some(1));
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((&id, shown)),
        &fields("second"),
        w(NOW + 9),
    )
    .unwrap();
}

#[test]
fn a_pull_echoing_this_pcs_upload_keeps_the_version() {
    let t = setup();
    let id = t.write(&["steam-1"], "first");
    let mut answers = full("entries", json!([]));
    answers.push(ok("entry", entry(&id, 1, "first", &["steam-1"])));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    let shown = seen(&t.conn(), &id);
    // The next pull brings the same entry back, as uploaded.
    t.sync(
        vec![card(&["steam-1"])],
        vec![
            journal(json!([entry(&id, 1, "first", &["steam-1"])]), "c2"),
            reviews(json!([]), "r2"),
        ],
    );
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((&id, shown)),
        &fields("second"),
        w(NOW + 9),
    )
    .unwrap();
}

#[test]
fn a_conflict_appearing_refuses_an_edit_opened_before_it() {
    let t = setup();
    t.pulled(entry(ID, 1, "old", &["steam-1"]), "steam-1");
    journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((ID, seen(&t.conn(), ID))),
        &fields("mine"),
        w(NOW),
    )
    .unwrap();
    let shown = seen(&t.conn(), ID);
    let mut answers = full("entries", json!([]));
    answers.push(conflict(entry(ID, 2, "theirs", &["steam-1"])));
    answers.extend(full("reviews", json!([])));
    t.sync(vec![card(&["steam-1"])], answers);
    let refused = journal::save_entry(
        &t.conn(),
        &strings(&["steam-1"]),
        Some((ID, shown)),
        &fields("more"),
        w(NOW + 9),
    );
    assert_eq!(Msg::from(refused.unwrap_err()).code, "editedMeanwhile");
}

#[test]
fn only_a_pass_that_changed_writing_tells_the_journal_tab() {
    let t = setup();
    let cards = || vec![card(&["steam-1"])];
    let mut answers = full("entries", json!([]));
    answers.extend(full("reviews", json!([])));
    assert!(!t.sync_shown(cards(), answers).1);
    let (_, shown) = t.sync_shown(
        cards(),
        vec![
            journal(json!([entry(ID, 1, "from the web", &["steam-1"])]), "c2"),
            reviews(json!([]), "r2"),
        ],
    );
    assert!(shown);
    // The same record again changes nothing shown.
    let (_, shown) = t.sync_shown(
        cards(),
        vec![
            journal(json!([entry(ID, 1, "from the web", &["steam-1"])]), "c3"),
            reviews(json!([]), "r3"),
        ],
    );
    assert!(!shown);
}
