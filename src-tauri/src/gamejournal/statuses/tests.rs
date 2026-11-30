//! Status sync against a loopback server and the fake keyring.

use serde_json::{Value, json};

use super::*;
use crate::gamejournal::client::Me;
use crate::gamejournal::testing::{closed_port, reply, serve_on};
use crate::gamejournal::tests::{Test, logged_in, session, unauthorized};

/// 2025-11-24T16:00:00Z.
const T: i64 = 1_764_000_000;
const COVER: &str = "https://cdn1.epicgames.com/offer/x/box-tall.jpg";

/// A session logged in as user `u1` of a server on a fixed port, so every sync of a test talks to one origin.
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

impl Setup {
    /// One sync against these answers; returns the cards taken from Game Journal and the requests.
    fn sync(&self, cards: Vec<Card>, answers: Vec<String>) -> (usize, Vec<String>) {
        let (_, server) = serve_on(self.port, answers);
        let taken = tauri::async_runtime::block_on(self.session.sync_statuses(cards));
        (taken, server.join().unwrap())
    }

    fn conn(&self) -> Connection {
        db::open(&self.session.db).unwrap()
    }

    fn set(&self, keys: &[&str], status: PlayStatus, at: i64) {
        db::set_status(&mut self.conn(), &strings(keys), status, at).unwrap();
    }

    fn status(&self, key: &str) -> Option<String> {
        db::pref(&self.conn(), key, db::STATUS).unwrap()
    }

    fn row(&self, card: &str) -> Option<Row> {
        rows(&self.conn(), &format!("http://127.0.0.1:{} u1", self.port))
            .unwrap()
            .remove(card)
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
            .then(|| COVER.into()),
    }
}

fn page(statuses: Value, cursor: &str, more: bool) -> String {
    reply(
        "200 OK",
        "",
        &json!({ "statuses": statuses, "cursor": cursor, "hasMore": more }).to_string(),
    )
}

fn empty_page() -> String {
    page(json!([]), "c1", false)
}

fn row(game: &str, status: &str, at: i64, keys: &[&str]) -> Value {
    json!({ "gameId": game, "status": status, "at": iso(at), "copyKeys": keys })
}

fn taken(game: &str) -> Value {
    json!({ "gameId": game, "status": "BEATEN", "at": iso(T), "stored": true, "copyKeys": [] })
}

fn results(items: Vec<Value>) -> String {
    reply("200 OK", "", &json!({ "results": items }).to_string())
}

fn items(request: &str) -> Vec<Value> {
    assert!(request.starts_with("POST /api/v1/statuses "), "{request}");
    let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    body["items"].as_array().unwrap().clone()
}

fn sent(keys: &[&str], status: &str, at: i64) -> Value {
    json!({ "copyKeys": keys, "status": status, "at": iso(at) })
}

#[test]
fn newest_wins_both_ways_and_a_tie_keeps_the_local_status() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Beaten, T + 10);
    s.set(&["steam-2"], PlayStatus::Playing, T);
    s.set(&["steam-3"], PlayStatus::Playing, T);
    let cards = || vec![card(&["steam-1"]), card(&["steam-2"]), card(&["steam-3"])];
    let (taken_down, requests) = s.sync(
        cards(),
        vec![
            page(
                json!([
                    row("g1", "DROPPED", T, &["steam-1"]),
                    row("g2", "BEATEN", T + 5, &["steam-2", "epic-Two"]),
                    row("g3", "DROPPED", T, &["steam-3"]),
                ]),
                "c1",
                false,
            ),
            results(vec![taken("g1"), taken("g3")]),
        ],
    );
    assert_eq!(taken_down, 1);
    assert!(requests[0].starts_with("GET /api/v1/statuses "));
    assert!(!requests[0].contains("since="));
    // Game Journal's newer status came down and isn't sent back; the newer local one and the tie go up.
    assert_eq!(s.status("steam-2"), Some(format!("beaten:{}", T + 5)));
    assert_eq!(s.status("steam-3"), Some(format!("playing:{T}")));
    assert_eq!(
        items(&requests[1]),
        [
            sent(&["steam-1"], "BEATEN", T + 10),
            sent(&["steam-3"], "PLAYING", T)
        ]
    );
    assert_eq!(iso(T + 10), "2025-11-24T16:00:10Z");
    // Nothing changed since: the next sync only reads the feed, from its cursor.
    let (_, requests) = s.sync(cards(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /api/v1/statuses?since=c1 "));
    assert!(
        s.session
            .statuses_synced(&s.session.credential().unwrap().unwrap())
            .is_some()
    );
}

#[test]
fn a_status_clamped_by_the_server_reads_as_older_whole_seconds() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Beaten, T);
    // The server's clock stamped Guild's own change a fraction before it.
    let clamped = json!([{ "gameId": "g1", "status": "PLAYING", "at": "2025-11-24T16:00:00.400Z", "copyKeys": ["steam-1"] }]);
    let (taken_down, _) = s.sync(
        vec![card(&["steam-1"])],
        vec![page(clamped, "c1", false), results(vec![taken("g1")])],
    );
    assert_eq!(taken_down, 0);
    assert_eq!(s.status("steam-1"), Some(format!("beaten:{T}")));
}

#[test]
fn a_merged_card_then_split_cards_regroup_with_the_last_status() {
    let s = setup();
    s.set(&["steam-1", "epic-A"], PlayStatus::Beaten, T);
    let (_, requests) = s.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![empty_page(), results(vec![taken("g1")])],
    );
    // A card with Steam targets the Steam game: no Epic cover.
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], "BEATEN", T)]
    );
    let (_, requests) = s.sync(vec![card(&["steam-1", "epic-A"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    // The twin went: each copy is its own card now, sent with the status it had.
    let (_, requests) = s.sync(
        vec![card(&["steam-1"]), card(&["epic-A"])],
        vec![empty_page(), results(vec![taken("g1"), taken("gA")])],
    );
    let mut epic = sent(&["epic-A"], "BEATEN", T);
    epic["epicCover"] = COVER.into();
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "BEATEN", T), epic]);
    // An Epic-only card's cover goes only with its first push.
    s.set(&["epic-A"], PlayStatus::Dropped, T + 60);
    let (_, requests) = s.sync(
        vec![card(&["steam-1"]), card(&["epic-A"])],
        vec![empty_page(), results(vec![taken("gA")])],
    );
    assert_eq!(items(&requests[1]), [sent(&["epic-A"], "DROPPED", T + 60)]);
}

#[test]
fn separate_keys_are_kept_and_their_games_still_count() {
    let s = setup();
    s.set(&["steam-1", "epic-A"], PlayStatus::Playing, T);
    let separate = json!({
        "gameId": "g1", "status": "PLAYING", "at": iso(T), "stored": true, "copyKeys": ["steam-1"],
        "separate": [{ "key": "epic-A", "gameId": "gA" }],
    });
    s.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![empty_page(), results(vec![separate])],
    );
    let agreed = s.row("steam-1").unwrap();
    assert_eq!(agreed.game_id.as_deref(), Some("g1"));
    assert_eq!(
        agreed.separate,
        [Separate {
            key: "epic-A".into(),
            game_id: "gA".into()
        }]
    );
    // The separate game's newer status (here under a key Guild doesn't have) reaches the card.
    let (taken_down, requests) = s.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![page(
            json!([row("gA", "BEATEN", T + 30, &["epic-Other"])]),
            "c2",
            false,
        )],
    );
    assert_eq!((taken_down, requests.len()), (1, 1));
    assert_eq!(s.status("epic-A"), Some(format!("beaten:{}", T + 30)));
    assert_eq!(s.status("steam-1"), Some(format!("beaten:{}", T + 30)));
}

#[test]
fn an_expired_cursor_reads_the_whole_feed_again() {
    let s = setup();
    s.sync(vec![], vec![page(json!([]), "old", false)]);
    let (taken_down, requests) = s.sync(
        vec![card(&["gog-7"])],
        vec![
            reply(
                "410 Gone",
                "",
                r#"{"error":{"code":"cursor_expired","message":"x"}}"#,
            ),
            page(json!([row("g7", "BEATEN", T, &["gog-7"])]), "p1", true),
            page(json!([]), "fresh", false),
        ],
    );
    assert_eq!(taken_down, 1);
    assert!(requests[0].starts_with("GET /api/v1/statuses?since=old "));
    assert!(requests[1].starts_with("GET /api/v1/statuses "));
    assert!(requests[2].starts_with("GET /api/v1/statuses?since=p1 "));
    let (_, requests) = s.sync(vec![card(&["gog-7"])], vec![empty_page()]);
    assert!(requests[0].starts_with("GET /api/v1/statuses?since=fresh "));
}

#[test]
fn games_added_in_guild_are_never_sent() {
    let s = setup();
    s.set(&["custom-abc"], PlayStatus::Beaten, T);
    let (_, requests) = s.sync(
        vec![card(&["custom-abc"])],
        vec![page(
            json!([row("g1", "DROPPED", T + 9, &["custom-abc"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(s.status("custom-abc"), Some(format!("beaten:{T}")));
}

#[test]
fn offline_then_a_later_sync_pushes() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Playing, T);
    // Nothing listens on the port yet.
    let offline = tauri::async_runtime::block_on(s.session.sync_statuses(vec![card(&["steam-1"])]));
    assert_eq!(offline, 0);
    assert_eq!(s.row("steam-1"), None);
    assert!(s.session.credential().unwrap().is_some());
    let (_, requests) = s.sync(
        vec![card(&["steam-1"])],
        vec![empty_page(), results(vec![taken("g1")])],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "PLAYING", T)]);
}

#[test]
fn batches_hold_at_most_500_cards() {
    let s = setup();
    let keys: Vec<String> = (1..=501).map(|i| format!("steam-{i}")).collect();
    {
        let mut conn = s.conn();
        for key in &keys {
            db::set_status(&mut conn, std::slice::from_ref(key), PlayStatus::Backlog, T).unwrap();
        }
    }
    let cards: Vec<Card> = keys.iter().map(|k| card(&[k])).collect();
    let (_, requests) = s.sync(
        cards,
        vec![
            empty_page(),
            results(vec![taken("g"); 500]),
            results(vec![taken("g")]),
        ],
    );
    assert_eq!(items(&requests[1]).len(), 500);
    assert_eq!(items(&requests[2]), [sent(&["steam-501"], "BACKLOG", T)]);
}

#[test]
fn rate_limits_wait() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Playing, T);
    s.set(&["steam-2"], PlayStatus::Playing, T);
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
    let (_, requests) = s.sync(
        cards(),
        vec![empty_page(), busy, results(vec![taken("g1"), new_games])],
    );
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(items(&requests[1]), items(&requests[2]));
    // The card Game Journal asked to wait for an hour isn't sent meanwhile.
    let (_, requests) = s.sync(cards(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    assert_eq!(s.row("steam-2"), None);
}

#[test]
fn a_refused_card_waits_until_it_changes() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Playing, T);
    let refused = json!({ "error": { "code": "invalid_input", "message": "x" } });
    s.sync(
        vec![card(&["steam-1"])],
        vec![empty_page(), results(vec![refused])],
    );
    let (_, requests) = s.sync(vec![card(&["steam-1"])], vec![empty_page()]);
    assert_eq!(requests.len(), 1);
    s.set(&["steam-1"], PlayStatus::Beaten, T + 1);
    let (_, requests) = s.sync(
        vec![card(&["steam-1"])],
        vec![empty_page(), results(vec![taken("g1")])],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], "BEATEN", T + 1)]);
}

#[test]
fn a_401_logs_out_and_stops() {
    let s = setup();
    s.set(&["steam-1"], PlayStatus::Playing, T);
    let (_, requests) = s.sync(vec![card(&["steam-1"])], vec![unauthorized()]);
    assert_eq!(requests.len(), 1);
    assert!(s.session.credential().unwrap().is_none());
    assert!(s.session.attention());
    // Logged out: a sync sends nothing.
    let taken = tauri::async_runtime::block_on(s.session.sync_statuses(vec![card(&["steam-1"])]));
    assert_eq!(taken, 0);
}

#[test]
#[ignore = "needs a local Game Journal: GAMEJOURNAL_LIVE=http://localhost:3100 and GAMEJOURNAL_LIVE_TOKEN"]
fn live_push_pull_and_regroup() {
    let server = std::env::var("GAMEJOURNAL_LIVE").unwrap();
    let token = std::env::var("GAMEJOURNAL_LIVE_TOKEN").unwrap();
    // Two Guild PCs on one account.
    let pc = |name: &str| {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        logged_in(&session, &server, &token);
        tauri::async_runtime::block_on(session.refresh());
        assert!(
            session
                .profile(&session.credential().unwrap().unwrap())
                .is_some(),
            "{name}: no profile"
        );
        (dir, session)
    };
    let (_a_dir, a) = pc("a");
    let (_b_dir, b) = pc("b");
    let set = |s: &Test, keys: &[&str], status, at| {
        db::set_status(&mut db::open(&s.db).unwrap(), &strings(keys), status, at).unwrap();
    };
    let get = |s: &Test, key: &str| db::pref(&db::open(&s.db).unwrap(), key, db::STATUS).unwrap();
    let scope = |s: &Test| {
        let c = s.credential().unwrap().unwrap();
        s.scope(&c).unwrap()
    };
    let agreed = |s: &Test, card: &str| {
        rows(&db::open(&s.db).unwrap(), &scope(s))
            .unwrap()
            .remove(card)
    };
    let sync = |s: &Test, cards: Vec<Card>| tauri::async_runtime::block_on(s.sync_statuses(cards));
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
    let first = agreed(&a, "steam-987650001").expect("the merged card was taken");
    println!("merged card: {first:?}");
    assert!(agreed(&a, "gog-987650002").is_some());
    assert!(agreed(&a, "custom-g2live").is_none());

    // PC b pulls both, then changes the GOG game later.
    let cards_b = || vec![merged(), card(&["gog-987650002"])];
    assert_eq!(sync(&b, cards_b()), 2);
    assert_eq!(get(&b, "epic-g2liveA"), Some(format!("beaten:{t}")));
    // Already grouped on the server: nothing goes back up.
    assert_eq!(
        agreed(&b, "steam-987650001").unwrap().keys,
        Some(strings(&["steam-987650001", "epic-g2liveA"]))
    );
    set(&b, &["gog-987650002"], PlayStatus::Dropped, t + 100);
    // Two edits within one second: the second is a second later and still taken.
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

    // PC a takes the newer ones; its own older local edit loses.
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

    // A tie keeps the local status on both sides.
    set(&a, &["gog-987650002"], PlayStatus::Backlog, t + 300);
    set(&b, &["gog-987650002"], PlayStatus::Beaten, t + 300);
    sync(&a, cards_a());
    sync(&b, cards_b());
    assert_eq!(
        get(&b, "gog-987650002"),
        Some(format!("beaten:{}", t + 300))
    );

    // The twin goes on PC a: the Epic copy splits off with the card's last status and its cover.
    sync(
        &a,
        vec![
            card(&["steam-987650001"]),
            card(&["epic-g2liveA"]),
            card(&["gog-987650002"]),
        ],
    );
    let epic = agreed(&a, "epic-g2liveA").expect("the split Epic card was taken");
    assert_ne!(epic.game_id, first.game_id);
    // A cursor the server doesn't know: the feed starts over.
    {
        let conn = db::open(&a.db).unwrap();
        let mut f = feed(&conn, &scope(&a)).unwrap();
        f.cursor = Some("bogus.cursor".into());
        save_feed(&conn, &f).unwrap();
    }
    sync(
        &a,
        vec![
            card(&["steam-987650001"]),
            card(&["epic-g2liveA"]),
            card(&["gog-987650002"]),
        ],
    );
    let fresh = feed(&db::open(&a.db).unwrap(), &scope(&a)).unwrap();
    assert_ne!(fresh.cursor.as_deref(), Some("bogus.cursor"));
    let client = Client::new(
        &server,
        Some(crate::gamejournal::client::Token::new(token.clone())),
    )
    .unwrap();
    let all = tauri::async_runtime::block_on(client.statuses(None)).unwrap();
    for row in &all.statuses {
        println!(
            "{} {} {} {:?}",
            row.game_id, row.status, row.at, row.copy_keys
        );
    }
    assert!(
        all.statuses
            .iter()
            .all(|r| !r.copy_keys.iter().any(|k| k.starts_with("custom-")))
    );
}
