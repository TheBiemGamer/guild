//! Status sync against a loopback server and the fake keyring.

use serde_json::{Value, json};

use super::*;
use crate::gamejournal::client::Me;
use crate::gamejournal::testing::{Answer, after, closed_port, reply, serve_on};
use crate::gamejournal::tests::{Test, logged_in, session, unauthorized};

/// 2025-11-24T16:00:00Z.
pub(super) const T: i64 = 1_764_000_000;
const COVER: &str = "https://cdn1.epicgames.com/offer/x/box-tall.jpg";

/// A session logged in as user `u1` of a server on a fixed port, so every sync of a test talks to one origin.
pub(super) struct Setup {
    _dir: tempfile::TempDir,
    pub(super) session: Test,
    pub(super) port: u16,
}

pub(super) fn setup() -> Setup {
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

impl Setup {
    /// One sync against these answers; returns how many cards changed locally, and the requests.
    pub(super) fn sync(&self, cards: Vec<Card>, answers: Vec<String>) -> (usize, Vec<String>) {
        self.sync_with(cards, answers.into_iter().map(Answer::from).collect())
    }

    pub(super) fn sync_with(&self, cards: Vec<Card>, answers: Vec<Answer>) -> (usize, Vec<String>) {
        let (_, server) = serve_on(self.port, answers);
        let changed = tauri::async_runtime::block_on(self.session.sync_statuses(cards, always()));
        (changed, server.join().unwrap())
    }

    pub(super) fn conn(&self) -> Connection {
        db::open(&self.session.db).unwrap()
    }

    fn set(&self, keys: &[&str], status: PlayStatus, at: i64) {
        db::write_status(&self.conn(), &strings(keys), status, at).unwrap();
    }

    fn status(&self, key: &str) -> Option<String> {
        db::pref(&self.conn(), key, db::STATUS).unwrap()
    }

    fn row(&self, card: &str) -> Option<Row> {
        row_of(&self.conn(), &self.scope(), card).unwrap()
    }

    pub(super) fn scope(&self) -> String {
        format!("_test|http://127.0.0.1:{} u1", self.port)
    }

    pub(super) fn synced(&self) -> Option<i64> {
        self.session.synced_lately()
    }
}

pub(super) fn always() -> Still {
    Arc::new(|_, _| true)
}

pub(super) fn strings(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| k.to_string()).collect()
}

pub(super) fn card(keys: &[&str]) -> Card {
    Card {
        key: keys[0].into(),
        keys: strings(keys),
        epic_cover: keys
            .iter()
            .any(|k| k.starts_with("epic-"))
            .then(|| COVER.into()),
    }
}

pub(super) fn page(statuses: Value, cursor: &str, more: bool) -> String {
    reply(
        "200 OK",
        "",
        &json!({ "statuses": statuses, "cursor": cursor, "hasMore": more }).to_string(),
    )
}

pub(super) fn empty_page() -> String {
    page(json!([]), "c1", false)
}

fn row(game: &str, status: &str, at: &str, keys: &[&str]) -> Value {
    json!({ "gameId": game, "status": status, "at": at, "copyKeys": keys })
}

/// Game Journal's answer for an item: the game's status after it, and its keys.
fn ack(game: &str, status: &str, at: &str, keys: &[&str]) -> Value {
    json!({ "gameId": game, "status": status, "at": at, "stored": true, "copyKeys": keys })
}

pub(super) fn results(items: Vec<Value>) -> String {
    reply("200 OK", "", &json!({ "results": items }).to_string())
}

pub(super) fn items(request: &str) -> Vec<Value> {
    assert!(request.starts_with("POST /api/v1/statuses "), "{request}");
    let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    body["items"].as_array().unwrap().clone()
}

fn sent(keys: &[&str], status: &str, at: i64) -> Value {
    json!({ "copyKeys": keys, "status": status, "at": iso(at) })
}

pub(super) fn s(at: i64) -> String {
    iso(at)
}

#[test]
fn newest_wins_both_ways_and_a_tie_goes_to_game_journal() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Beaten, T + 10);
    t.set(&["steam-2"], PlayStatus::Playing, T);
    t.set(&["steam-3"], PlayStatus::Playing, T);
    let cards = || vec![card(&["steam-1"]), card(&["steam-2"]), card(&["steam-3"])];
    let (changed, requests) = t.sync(
        cards(),
        vec![
            page(
                json!([
                    row("g1", "DROPPED", &s(T), &["steam-1"]),
                    row("g2", "BEATEN", &s(T + 5), &["steam-2", "epic-Two"]),
                    // Stored in the same second as the local edit, so the server keeps it: Guild takes it too.
                    row("g3", "DROPPED", "2025-11-24T16:00:00.000Z", &["steam-3"]),
                ]),
                "c1",
                false,
            ),
            results(vec![
                ack("g1", "BEATEN", &s(T + 10), &["steam-1"]),
                ack("g2", "BEATEN", &s(T + 5), &["steam-2", "epic-Two"]),
                ack("g3", "DROPPED", &s(T), &["steam-3"]),
            ]),
        ],
    );
    assert_eq!(changed, 2);
    assert!(!requests[0].contains("since="));
    assert_eq!(t.status("steam-2"), Some(format!("beaten:{}", T + 5)));
    assert_eq!(t.status("steam-3"), Some(format!("dropped:{T}")));
    // The newer local one goes up, and so do the two local ones the newer statuses replaced before they went up
    // (history on Game Journal); what came down isn't sent back.
    assert_eq!(
        items(&requests[1]),
        [
            sent(&["steam-1"], "BEATEN", T + 10),
            sent(&["steam-2"], "PLAYING", T),
            sent(&["steam-3"], "PLAYING", T),
        ]
    );
    assert_eq!(t.status("steam-2"), Some(format!("beaten:{}", T + 5)));
    assert_eq!(iso(T + 10), "2025-11-24T16:00:10Z");
    // Agreed: the next sync only reads the feed, from its cursor.
    let (_, requests) = t.sync(cards(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating&since=c1 "));
    assert!(t.synced().is_some());
}

#[test]
fn a_clamped_answer_lost_then_retried_ends_in_agreement() {
    let t = setup();
    // This PC's clock runs 60 s fast.
    t.set(&["steam-1"], PlayStatus::Beaten, T + 60);
    let cards = || vec![card(&["steam-1"])];
    // The server stores it clamped to its clock, but the answer never arrives.
    let (_, first) = t.sync(cards(), vec![empty_page(), String::new()]);
    assert_eq!(t.row("steam-1"), None);
    assert_eq!(t.synced(), None);
    let clamped = "2025-11-24T16:00:01.400Z";
    let (changed, retry) = t.sync(
        cards(),
        vec![
            page(
                json!([row("g1", "BEATEN", clamped, &["steam-1"])]),
                "c2",
                false,
            ),
            results(vec![ack("g1", "BEATEN", clamped, &["steam-1"])]),
        ],
    );
    // The same observation again, so the server takes it as a retry; then Guild takes the server's time.
    assert_eq!(items(&retry[1]), items(&first[1]));
    assert_eq!(changed, 1);
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 1)));
    let agreed = t.row("steam-1").unwrap();
    assert_eq!((agreed.status, agreed.at), (PlayStatus::Beaten, T + 1));
    let (_, requests) = t.sync(
        cards(),
        vec![page(
            json!([row("g1", "BEATEN", clamped, &["steam-1"])]),
            "c3",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 1)));
}

#[test]
fn a_status_that_won_on_the_server_comes_back_unless_the_card_changed_meanwhile() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    t.set(&["steam-2"], PlayStatus::Playing, T);
    let cards = || vec![card(&["steam-1"]), card(&["steam-2"])];
    let db = t.session.db.clone();
    let answer = results(vec![
        ack("g1", "DROPPED", &s(T + 50), &["steam-1"]),
        ack("g2", "DROPPED", &s(T + 50), &["steam-2"]),
    ]);
    let (changed, _) = t.sync_with(
        cards(),
        vec![
            empty_page().into(),
            // The owner sets steam-2 while the answer is on its way.
            after(
                move || {
                    db::write_status(
                        &db::open(&db).unwrap(),
                        &strings(&["steam-2"]),
                        PlayStatus::Beaten,
                        T + 99,
                    )
                    .unwrap()
                },
                answer,
            ),
        ],
    );
    assert_eq!(changed, 1);
    assert_eq!(t.status("steam-1"), Some(format!("dropped:{}", T + 50)));
    assert_eq!(t.status("steam-2"), Some(format!("beaten:{}", T + 99)));
    // The edit made while the answer came still has to go up: not synced yet.
    assert_eq!(t.synced(), None);
    let (_, requests) = t.sync(
        cards(),
        vec![
            empty_page(),
            results(vec![ack("g2", "BEATEN", &s(T + 99), &["steam-2"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-2"], "BEATEN", T + 99)]);
}

#[test]
fn a_card_split_in_guild_keeps_its_link_on_game_journal() {
    let t = setup();
    t.set(&["steam-1", "epic-A"], PlayStatus::Beaten, T);
    t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
        ],
    );
    // The twin match goes away here: two cards, but Game Journal keeps the link, so nothing is sent to move it.
    let split = || vec![card(&["steam-1"]), card(&["epic-A"])];
    let (_, requests) = t.sync(split(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert!(t.synced().is_some());
    // The linked game's newer status reaches both cards.
    let (changed, _) = t.sync(
        split(),
        vec![page(
            json!([row("g1", "DROPPED", &s(T + 10), &["steam-1", "epic-A"])]),
            "c2",
            false,
        )],
    );
    assert_eq!(changed, 2);
    assert_eq!(t.status("epic-A"), Some(format!("dropped:{}", T + 10)));
    // An edit of the Epic card goes up with its key alone, which Game Journal resolves through the link.
    t.set(&["epic-A"], PlayStatus::Playing, T + 20);
    let (_, requests) = t.sync(
        split(),
        vec![
            empty_page(),
            results(vec![ack(
                "g1",
                "PLAYING",
                &s(T + 20),
                &["steam-1", "epic-A"],
            )]),
        ],
    );
    let mut epic = sent(&["epic-A"], "PLAYING", T + 20);
    epic["epicCover"] = COVER.into();
    assert_eq!(items(&requests[1]), [epic]);
}

#[test]
fn separate_keys_are_recorded() {
    let t = setup();
    t.set(&["steam-1", "epic-A"], PlayStatus::Playing, T);
    let mut answer = ack("g1", "PLAYING", &s(T), &["steam-1"]);
    answer["separate"] = json!([{ "key": "epic-A", "gameId": "gA" }]);
    t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![empty_page(), results(vec![answer])],
    );
    let agreed = t.row("steam-1").unwrap();
    assert_eq!(agreed.game_id.as_deref(), Some("g1"));
    assert_eq!(
        agreed.separate,
        [Separate {
            key: "epic-A".into(),
            game_id: "gA".into()
        }]
    );
    // The separate game's own newer status still reaches the card through its key.
    let (changed, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![page(
            json!([row("gA", "BEATEN", &s(T + 30), &["epic-A"])]),
            "c2",
            false,
        )],
    );
    assert_eq!((changed, requests.len()), (1, 1));
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 30)));
}

#[test]
fn a_status_for_a_game_not_in_the_library_yet_waits_for_its_card() {
    let t = setup();
    t.sync(
        vec![],
        vec![page(
            json!([row("g7", "BEATEN", &s(T), &["gog-7"])]),
            "c1",
            false,
        )],
    );
    // GOG's scan brings the game later; the feed has nothing new by then.
    let (changed, requests) = t.sync(vec![card(&["gog-7"])], vec![empty_page()]);
    assert_eq!((changed, requests.len()), (1, 1));
    assert_eq!(t.status("gog-7"), Some(format!("beaten:{T}")));
}

#[test]
fn an_expired_cursor_reads_the_whole_feed_again_once() {
    let t = setup();
    let gone = || {
        reply(
            "410 Gone",
            "",
            r#"{"error":{"code":"cursor_expired","message":"x"}}"#,
        )
    };
    t.sync(vec![], vec![page(json!([]), "old", false)]);
    let (changed, requests) = t.sync(
        vec![card(&["gog-7"])],
        vec![
            gone(),
            page(json!([row("g7", "BEATEN", &s(T), &["gog-7"])]), "p1", true),
            page(json!([]), "fresh", false),
        ],
    );
    assert_eq!(changed, 1);
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating&since=old "));
    assert!(requests[1].starts_with("GET /api/v1/statuses?include=rating "));
    assert!(requests[2].starts_with("GET /api/v1/statuses?include=rating&since=p1 "));
    let (_, requests) = t.sync(
        vec![card(&["gog-7"])],
        vec![gone(), page(json!([]), "p2", true), gone()],
    );
    // A second 410 in one sync ends it.
    assert_eq!(requests.len(), 3);
    let (_, requests) = t.sync(vec![card(&["gog-7"])], vec![empty_page()]);
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating&since=p2 "));
}

#[test]
fn games_added_in_guild_are_never_sent() {
    let t = setup();
    t.set(&["custom-abc"], PlayStatus::Beaten, T);
    let (_, requests) = t.sync(
        vec![card(&["custom-abc"])],
        vec![page(
            json!([row("g1", "DROPPED", &s(T + 9), &["custom-abc"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(t.status("custom-abc"), Some(format!("beaten:{T}")));
}

#[test]
fn offline_then_a_later_sync_pushes() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    // Nothing listens on the port yet.
    let offline =
        tauri::async_runtime::block_on(t.session.sync_statuses(vec![card(&["steam-1"])], always()));
    assert_eq!(offline, 0);
    assert_eq!(t.row("steam-1"), None);
    assert!(t.session.credential().unwrap().is_some());
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "PLAYING", &s(T), &["steam-1"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "PLAYING", T)]);
}

#[test]
fn batches_hold_at_most_500_cards() {
    let t = setup();
    let keys: Vec<String> = (1..=501).map(|i| format!("steam-{i}")).collect();
    {
        let conn = t.conn();
        for key in &keys {
            db::write_status(&conn, std::slice::from_ref(key), PlayStatus::Backlog, T).unwrap();
        }
    }
    let cards: Vec<Card> = keys.iter().map(|k| card(&[k])).collect();
    let acked = |n| results(vec![ack("g", "BACKLOG", &s(T), &[]); n]);
    let (changed, requests) = t.sync(cards, vec![empty_page(), acked(500), acked(1)]);
    assert_eq!(changed, 0);
    assert_eq!(items(&requests[1]).len(), 500);
    assert_eq!(items(&requests[2]), [sent(&["steam-501"], "BACKLOG", T)]);
}

#[test]
fn rate_limits_wait() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    t.set(&["steam-2"], PlayStatus::Playing, T);
    let cards = || vec![card(&["steam-1"]), card(&["steam-2"])];
    let busy = reply(
        "429 Too Many Requests",
        "Retry-After: 1\r\n",
        r#"{"error":{"code":"rate_limited","message":"x"}}"#,
    );
    let new_games = json!({ "error": {
        "code": "rate_limited", "reason": "new_games_per_day", "message": "x", "retryAfter": 3600,
    }});
    let started = Instant::now();
    let (_, requests) = t.sync(
        cards(),
        vec![
            empty_page(),
            busy,
            results(vec![ack("g1", "PLAYING", &s(T), &["steam-1"]), new_games]),
        ],
    );
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(items(&requests[1]), items(&requests[2]));
    // The card Game Journal asked to wait for an hour isn't sent meanwhile, and the sync isn't complete.
    let (_, requests) = t.sync(cards(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert_eq!(t.row("steam-2"), None);
    assert_eq!(t.synced(), None);
}

#[test]
fn a_refused_card_is_not_agreed_and_waits_until_it_changes() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let refused = json!({ "error": { "code": "invalid_input", "message": "x" } });
    t.sync(
        vec![card(&["steam-1"])],
        vec![empty_page(), results(vec![refused])],
    );
    assert_eq!(t.row("steam-1"), None);
    let (_, requests) = t.sync(vec![card(&["steam-1"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert_eq!(t.synced(), None);
    t.set(&["steam-1"], PlayStatus::Beaten, T + 1);
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "BEATEN", &s(T + 1), &["steam-1"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "BEATEN", T + 1)]);
}

#[test]
fn a_401_logs_out_and_stops() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let (_, requests) = t.sync(vec![card(&["steam-1"])], vec![unauthorized()]);
    assert_eq!(requests.len(), 1);
    assert!(t.session.credential().unwrap().is_none());
    assert!(t.session.attention());
    assert!(t.session.known_logged_out());
}

#[test]
fn an_answer_after_a_log_out_changes_nothing() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let session = Arc::clone(&t.session);
    // The owner logs out while the feed is on its way.
    let (changed, requests) = t.sync_with(
        vec![card(&["steam-1"])],
        vec![after(
            move || drop(session.take().unwrap()),
            page(
                json!([row("g1", "BEATEN", &s(T + 9), &["steam-1"])]),
                "c1",
                false,
            ),
        )],
    );
    assert_eq!((changed, requests.len()), (0, 1));
    assert_eq!(t.status("steam-1"), Some(format!("playing:{T}")));
    let conn = t.conn();
    assert!(games(&conn, &t.scope()).unwrap().is_empty());
    assert_eq!(feed(&conn, &t.scope()).unwrap().cursor, None);
}

#[test]
fn logged_out_is_known_without_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    assert!(session.known_logged_out());
    let t = setup();
    assert!(!t.session.known_logged_out());
    t.session.take().unwrap();
    assert!(t.session.known_logged_out());
}

fn failed() -> Value {
    json!({ "error": { "code": "internal", "message": "x" } })
}

#[test]
fn a_card_that_failed_in_a_batch_goes_again_and_only_it() {
    // The first card fails and the second is taken, then the other way round.
    let keys = ["steam-1", "steam-2"];
    for failing in [0, 1] {
        let t = setup();
        for key in keys {
            t.set(&[key], PlayStatus::Playing, T);
        }
        let cards = || keys.iter().map(|k| card(&[k])).collect::<Vec<_>>();
        let taken = |i: usize| ack(["g1", "g2"][i], "PLAYING", &s(T), &[keys[i]]);
        let mut answers = vec![taken(0), taken(1)];
        answers[failing] = failed();
        t.sync(cards(), vec![empty_page(), results(answers)]);
        assert_eq!(t.synced(), None);
        let (_, requests) = t.sync(cards(), vec![empty_page(), results(vec![taken(failing)])]);
        assert_eq!(items(&requests[1]), [sent(&[keys[failing]], "PLAYING", T)]);
        assert!(t.synced().is_some());
    }
}

#[test]
fn a_key_on_no_game_goes_up_once_and_a_key_on_another_game_stays() {
    let t = setup();
    // Game Journal has the Steam copy on g1 and the GOG copy linked to g7 by another PC; it has never seen the Epic one.
    let feed = || {
        page(
            json!([
                row("g1", "BEATEN", &s(T), &["steam-1"]),
                row("g7", "PLAYING", &s(T - 50), &["gog-7"]),
            ]),
            "c1",
            false,
        )
    };
    let cards = || vec![card(&["steam-1", "epic-A", "gog-7"])];
    let (_, requests) = t.sync(
        cards(),
        vec![
            feed(),
            results(vec![ack("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
        ],
    );
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A", "gog-7"], "BEATEN", T)]
    );
    // The GOG copy stays on its own game there: not sent again, and the sync is complete.
    let (_, requests) = t.sync(cards(), vec![feed()]);
    assert_eq!(requests.len(), 1);
    assert!(t.synced().is_some());
}

#[test]
fn a_card_whose_keys_changed_during_the_sync_waits() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let (_, server) = serve_on(t.port, vec![empty_page()]);
    // The twin lookup merged the card meanwhile.
    let changed: Still = Arc::new(|_, _| false);
    tauri::async_runtime::block_on(t.session.sync_statuses(vec![card(&["steam-1"])], changed));
    assert_eq!(server.join().unwrap().len(), 1);
    assert_eq!(t.synced(), None);
}

#[test]
fn a_log_out_while_the_database_is_busy_changes_nothing() {
    let t = setup();
    let db = t.session.db.clone();
    // Another writer holds the database while the feed page arrives.
    let (locked_tx, locked) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let conn = db::open(&db).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        locked_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        conn.execute_batch("COMMIT").unwrap();
    });
    locked.recv().unwrap();
    let session = Arc::clone(&t.session);
    let logout = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        session.take().unwrap();
    });
    let (changed, _) = t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([row("g1", "BEATEN", &s(T), &["steam-1"])]),
            "c1",
            false,
        )],
    );
    writer.join().unwrap();
    logout.join().unwrap();
    assert_eq!(changed, 0);
    assert_eq!(t.status("steam-1"), None);
    let conn = t.conn();
    assert!(games(&conn, &t.scope()).unwrap().is_empty());
    assert_eq!(feed(&conn, &t.scope()).unwrap().cursor, None);
}

#[test]
fn a_key_on_two_games_takes_the_newer_whatever_comes_last() {
    let t = setup();
    let (changed, _) = t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([
                row("g2", "BEATEN", &s(T + 10), &["steam-1"]),
                // The game it was linked to before, older, read after.
                row("g1", "PLAYING", &s(T), &["steam-1"]),
            ]),
            "c1",
            false,
        )],
    );
    assert_eq!(changed, 1);
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 10)));
}

#[test]
fn an_unsent_status_a_newer_one_replaced_still_goes_up_once() {
    let t = setup();
    // Set offline; the web had a newer one.
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            page(
                json!([row("g1", "BEATEN", &s(T + 10), &["steam-1"])]),
                "c1",
                false,
            ),
            results(vec![ack("g1", "BEATEN", &s(T + 10), &["steam-1"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "PLAYING", T)]);
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 10)));
    assert_eq!(t.row("steam-1").unwrap().pending, None);
    let (_, requests) = t.sync(vec![card(&["steam-1"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert!(t.synced().is_some());
}

#[test]
fn new_keys_alone_resend_the_observation_the_server_already_has() {
    let t = setup();
    // A fast clock: the server clamps the time.
    t.set(&["steam-1"], PlayStatus::Beaten, T + 60);
    t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack(
                "g1",
                "BEATEN",
                "2025-11-24T16:00:01.400Z",
                &["steam-1"],
            )]),
        ],
    );
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 1)));
    // The twin is found: the same observation goes up with both keys, so the server only regroups.
    let (_, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            empty_page(),
            results(vec![ack(
                "g1",
                "BEATEN",
                "2025-11-24T16:00:01.400Z",
                &["steam-1", "epic-A"],
            )]),
        ],
    );
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "BEATEN", T + 60)]
    );
    assert_eq!(t.status("epic-A"), None);
}

#[test]
fn a_log_out_ends_a_rate_limit_wait() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let session = Arc::clone(&t.session);
    let busy = reply(
        "429 Too Many Requests",
        "Retry-After: 3600\r\n",
        r#"{"error":{"code":"rate_limited","message":"x"}}"#,
    );
    let started = Instant::now();
    let (_, requests) = t.sync_with(
        vec![card(&["steam-1"])],
        vec![
            empty_page().into(),
            after(
                move || {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(300));
                        session.take().unwrap();
                    });
                },
                busy,
            ),
        ],
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(requests.len(), 2);
}

#[test]
fn a_push_answer_after_a_log_out_changes_nothing() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let session = Arc::clone(&t.session);
    let (changed, _) = t.sync_with(
        vec![card(&["steam-1"])],
        vec![
            empty_page().into(),
            after(
                move || drop(session.take().unwrap()),
                results(vec![ack("g1", "DROPPED", &s(T + 9), &["steam-1"])]),
            ),
        ],
    );
    assert_eq!(changed, 0);
    assert_eq!(t.status("steam-1"), Some(format!("playing:{T}")));
    assert_eq!(t.row("steam-1"), None);
}

#[test]
fn another_account_starts_over_and_the_old_one_is_dropped() {
    let t = setup();
    t.set(&["steam-1"], PlayStatus::Playing, T);
    let push = || {
        vec![
            empty_page(),
            results(vec![ack("g1", "PLAYING", &s(T), &["steam-1"])]),
        ]
    };
    t.sync(vec![card(&["steam-1"])], push());
    let first = t.scope();
    assert!(t.row("steam-1").is_some());
    // Logged out, then in as another user on the same server.
    t.session.take().unwrap();
    let credential = logged_in(&t.session, &format!("http://127.0.0.1:{}", t.port), "tok2");
    let me = Me {
        id: "u2".into(),
        username: "other".into(),
        display_name: "Other".into(),
        avatar_url: None,
    };
    let generation = *t.session.life();
    t.session
        .save_profile(generation, &credential.id, &me, None);
    let (_, requests) = t.sync(vec![card(&["steam-1"])], push());
    assert!(!requests[0].contains("since="));
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "PLAYING", T)]);
    let conn = t.conn();
    assert_eq!(row_of(&conn, &first, "steam-1").unwrap(), None);
    let second = format!("_test|http://127.0.0.1:{} u2", t.port);
    assert!(row_of(&conn, &second, "steam-1").unwrap().is_some());
}

#[test]
fn a_pc_with_only_the_epic_copy_edits_through_the_link() {
    let t = setup();
    // Another PC merged the Steam and Epic copies; this PC has only the Epic one.
    let merged = || {
        page(
            json!([row("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
            "c1",
            false,
        )
    };
    let (changed, requests) = t.sync(vec![card(&["epic-A"])], vec![merged()]);
    assert_eq!((changed, requests.len()), (1, 1));
    // An edit here goes up as the Epic key alone, which Game Journal resolves to the merged game.
    t.set(&["epic-A"], PlayStatus::Dropped, T + 5);
    let (_, requests) = t.sync(
        vec![card(&["epic-A"])],
        vec![
            empty_page(),
            results(vec![ack(
                "g1",
                "DROPPED",
                &s(T + 5),
                &["steam-1", "epic-A"],
            )]),
        ],
    );
    let mut epic = sent(&["epic-A"], "DROPPED", T + 5);
    epic["epicCover"] = COVER.into();
    assert_eq!(items(&requests[1]), [epic]);
    let (_, requests) = t.sync(vec![card(&["epic-A"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
}

#[test]
fn a_card_without_a_copy_another_pc_merged_leaves_that_copy_alone() {
    let t = setup();
    // Another PC merged three copies; this PC has no GOG copy.
    let three = &["steam-1", "epic-A", "gog-9"];
    let (_, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![page(
            json!([row("g1", "PLAYING", &s(T), three)]),
            "c1",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
    t.set(&["steam-1", "epic-A"], PlayStatus::Beaten, T + 5);
    let (_, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "BEATEN", &s(T + 5), three)]),
        ],
    );
    // No `split`, and nothing to repair after: the GOG copy stays on the game.
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "BEATEN", T + 5)]
    );
    let (_, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![page(
            json!([row("g1", "BEATEN", &s(T + 5), three)]),
            "c2",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
}

#[test]
fn a_merged_copy_whose_partner_left_the_library_stays_linked() {
    let t = setup();
    t.set(&["steam-1", "epic-A"], PlayStatus::Beaten, T);
    t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
        ],
    );
    // The Steam copy is gone: only the Epic card is left, and nothing needs sending.
    let (_, requests) = t.sync(vec![card(&["epic-A"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert!(t.synced().is_some());
}

#[test]
fn an_equal_status_on_two_accounts_belongs_to_each() {
    let t = setup();
    let merged = || vec![card(&["steam-1", "epic-A"])];
    // Account u1 gives the card its status.
    t.sync(
        merged(),
        vec![page(
            json!([row("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
            "c1",
            false,
        )],
    );
    let switch = |id: &str| {
        t.session.take().unwrap();
        let credential = logged_in(&t.session, &format!("http://127.0.0.1:{}", t.port), "tok");
        let me = Me {
            id: id.into(),
            username: id.into(),
            display_name: id.into(),
            avatar_url: None,
        };
        let generation = *t.session.life();
        t.session
            .save_profile(generation, &credential.id, &me, None);
    };
    // u2 has the same status, but only the Steam copy: its own observation goes up to link the Epic one.
    switch("u2");
    let (_, requests) = t.sync(
        merged(),
        vec![
            page(
                json!([row("g9", "BEATEN", &s(T), &["steam-1"])]),
                "d1",
                false,
            ),
            results(vec![ack("g9", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
        ],
    );
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "BEATEN", T)]
    );
    // Back on u1, which has it all: nothing to send.
    switch("u1");
    let (_, requests) = t.sync(
        merged(),
        vec![page(
            json!([row("g1", "BEATEN", &s(T), &["steam-1", "epic-A"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
}

#[test]
fn a_pending_observation_goes_to_the_cards_game_as_history_only() {
    let t = setup();
    t.set(&["steam-1", "epic-A"], PlayStatus::Playing, T);
    // The card's own game has a newer status; the local one becomes history there.
    let (changed, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            page(
                json!([row("g1", "BEATEN", &s(T + 10), &["steam-1", "epic-A"])]),
                "c1",
                false,
            ),
            results(vec![ack(
                "g1",
                "BEATEN",
                &s(T + 10),
                &["steam-1", "epic-A"],
            )]),
        ],
    );
    assert_eq!(changed, 1);
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "PLAYING", T)]
    );
    // Game Journal's status stays the card's: the history item never becomes current here.
    assert_eq!(t.status("epic-A"), Some(format!("beaten:{}", T + 10)));
    let agreed = t.row("steam-1").unwrap();
    assert_eq!(
        (agreed.status, agreed.at, agreed.pending),
        (PlayStatus::Beaten, T + 10, None)
    );
}

#[test]
fn a_status_from_one_account_never_goes_to_another() {
    let t = setup();
    let (changed, _) = t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([row("g1", "BEATEN", &s(T), &["steam-1"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(changed, 1);
    t.session.take().unwrap();
    let credential = logged_in(&t.session, &format!("http://127.0.0.1:{}", t.port), "tok2");
    let me = Me {
        id: "u2".into(),
        username: "other".into(),
        display_name: "Other".into(),
        avatar_url: None,
    };
    let generation = *t.session.life();
    t.session
        .save_profile(generation, &credential.id, &me, None);
    let (_, requests) = t.sync(vec![card(&["steam-1"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    // An edit made here is this PC's own, so it goes up to the new account.
    t.set(&["steam-1"], PlayStatus::Dropped, T + 9);
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack("g1", "DROPPED", &s(T + 9), &["steam-1"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "DROPPED", T + 9)]);
}

#[test]
fn an_unsent_status_replaced_from_a_separate_game_is_dropped() {
    let t = setup();
    t.set(&["steam-1", "epic-A"], PlayStatus::Playing, T);
    // The Epic key's own game (kept apart for its journal) has a newer status; the Steam game has none.
    let (_, requests) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![
            page(
                json!([row("gA", "BEATEN", &s(T + 10), &["epic-A"])]),
                "c1",
                false,
            ),
            results(vec![ack(
                "g1",
                "BEATEN",
                &s(T + 10),
                &["steam-1", "epic-A"],
            )]),
        ],
    );
    assert_eq!(t.status("steam-1"), Some(format!("beaten:{}", T + 10)));
    // The card's keys go to its game with the status it shows; the replaced observation doesn't.
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "BEATEN", T + 10)]
    );
    assert_eq!(t.row("steam-1").unwrap().pending, None);
}

#[test]
#[ignore = "needs a local Game Journal: GAMEJOURNAL_LIVE=http://localhost:3100 and GAMEJOURNAL_LIVE_TOKEN"]
fn live_push_pull_and_regroup() {
    let server = std::env::var("GAMEJOURNAL_LIVE").unwrap();
    let token = std::env::var("GAMEJOURNAL_LIVE_TOKEN").unwrap();
    let host = Url::parse(&server).unwrap();
    assert!(
        matches!(host.host_str(), Some("localhost" | "127.0.0.1")),
        "only a local server"
    );
    // Two Guild PCs on one account.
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
    let set = |s: &Test, keys: &[&str], status, at| {
        db::set_status(&mut db::open(&s.db).unwrap(), &strings(keys), status, at).unwrap();
    };
    let get = |s: &Test, key: &str| db::pref(&db::open(&s.db).unwrap(), key, db::STATUS).unwrap();
    let scope = |s: &Test| {
        let c = s.credential().unwrap().unwrap();
        s.scope(&c).unwrap()
    };
    let agreed = |s: &Test, card: &str| row_of(&db::open(&s.db).unwrap(), &scope(s), card).unwrap();
    let sync = |s: &Test, cards: Vec<Card>| {
        tauri::async_runtime::block_on(s.sync_statuses(cards, always()))
    };
    let client = Client::new(
        &server,
        Some(crate::gamejournal::client::Token::new(token.clone())),
    )
    .unwrap();
    let on_server = |key: &str| {
        let all = tauri::async_runtime::block_on(client.statuses(None)).unwrap();
        all.statuses
            .into_iter()
            .find(|r| r.copy_keys.iter().any(|k| k == key))
            .map(|r| {
                format!(
                    "{}:{}",
                    r.status.unwrap().to_ascii_lowercase(),
                    millis(&r.at.unwrap()).unwrap() / 1000
                )
            })
    };
    let t = crate::library::unix_now() - 1000;
    let merged = || card(&["steam-987650001", "epic-g2liveA"]);

    set(
        &a,
        &["steam-987650001", "epic-g2liveA"],
        PlayStatus::Beaten,
        t,
    );
    set(&a, &["gog-987650002"], PlayStatus::Playing, t);
    set(&a, &["custom-g2live"], PlayStatus::Dropped, t);
    let cards_a = || vec![merged(), card(&["gog-987650002"]), card(&["custom-g2live"])];
    assert_eq!(sync(&a, cards_a()), 0);
    assert!(
        agreed(&a, "steam-987650001").is_some(),
        "the merged card was taken"
    );
    assert!(agreed(&a, "gog-987650002").is_some());
    assert!(agreed(&a, "custom-g2live").is_none());
    assert!(a.synced_lately().is_some());

    // PC b pulls both; one server game holds both keys, so nothing goes back up.
    let cards_b = || vec![merged(), card(&["gog-987650002"])];
    assert_eq!(sync(&b, cards_b()), 2);
    assert_eq!(get(&b, "epic-g2liveA"), Some(format!("beaten:{t}")));
    assert_eq!(agreed(&b, "steam-987650001").unwrap().sent, None);
    assert!(b.synced_lately().is_some());
    set(&b, &["gog-987650002"], PlayStatus::Dropped, t + 100);
    // Two edits within one second: the second is a second later.
    set(
        &b,
        &["steam-987650001", "epic-g2liveA"],
        PlayStatus::Playing,
        t + 200,
    );
    set(
        &b,
        &["steam-987650001", "epic-g2liveA"],
        PlayStatus::Dropped,
        t + 200,
    );
    assert_eq!(
        get(&b, "steam-987650001"),
        Some(format!("dropped:{}", t + 201))
    );
    assert_eq!(sync(&b, cards_b()), 0);

    // PC a takes the newer ones over its own older local edit.
    set(&a, &["gog-987650002"], PlayStatus::Beaten, t + 50);
    assert_eq!(sync(&a, cards_a()), 2);
    assert_eq!(
        get(&a, "gog-987650002"),
        Some(format!("dropped:{}", t + 100))
    );
    assert_eq!(
        get(&a, "epic-g2liveA"),
        Some(format!("dropped:{}", t + 201))
    );

    // Both PCs set the same second: the server keeps the first, and both PCs end up with it.
    set(&a, &["gog-987650002"], PlayStatus::Backlog, t + 300);
    set(&b, &["gog-987650002"], PlayStatus::Beaten, t + 300);
    sync(&a, cards_a());
    sync(&b, cards_b());
    sync(&a, cards_a());
    let backlog = Some(format!("backlog:{}", t + 300));
    assert_eq!(get(&a, "gog-987650002"), backlog);
    assert_eq!(get(&b, "gog-987650002"), backlog);
    assert_eq!(on_server("gog-987650002"), backlog);

    // The twin goes on PC a: Game Journal keeps the link, so nothing moves, and a later status reaches both cards.
    let split = || {
        vec![
            card(&["steam-987650001"]),
            card(&["epic-g2liveA"]),
            card(&["gog-987650002"]),
        ]
    };
    sync(&a, split());
    set(
        &b,
        &["steam-987650001", "epic-g2liveA"],
        PlayStatus::Backlog,
        t + 400,
    );
    sync(&b, cards_b());
    sync(&a, split());
    let backlog = Some(format!("backlog:{}", t + 400));
    assert_eq!(get(&a, "steam-987650001"), backlog);
    assert_eq!(get(&a, "epic-g2liveA"), backlog);
    assert_eq!(on_server("epic-g2liveA"), backlog);
    // A cursor the server doesn't know: the feed starts over.
    {
        let conn = db::open(&a.db).unwrap();
        let mut f = feed(&conn, &scope(&a)).unwrap();
        f.cursor = Some("bogus.cursor".into());
        save_feed(&conn, &f).unwrap();
    }
    sync(&a, split());
    let fresh = feed(&db::open(&a.db).unwrap(), &scope(&a)).unwrap();
    assert_ne!(fresh.cursor.as_deref(), Some("bogus.cursor"));
    let all = tauri::async_runtime::block_on(client.statuses(None)).unwrap();
    assert!(
        all.statuses
            .iter()
            .all(|r| !r.copy_keys.iter().any(|k| k.starts_with("custom-")))
    );
    // PC a merges them again; a fresh PC with only the Epic copy edits it through the link.
    set(
        &a,
        &["steam-987650001", "epic-g2liveA"],
        PlayStatus::Playing,
        t + 600,
    );
    sync(&a, cards_a());
    let (_c_dir, c) = pc();
    sync(&c, vec![card(&["epic-g2liveA"])]);
    set(&c, &["epic-g2liveA"], PlayStatus::Dropped, t + 700);
    sync(&c, vec![card(&["epic-g2liveA"])]);
    let dropped = Some(format!("dropped:{}", t + 700));
    assert_eq!(on_server("steam-987650001"), dropped);
    assert_eq!(on_server("epic-g2liveA"), dropped);
    sync(&a, cards_a());
    assert_eq!(get(&a, "steam-987650001"), dropped);
}
