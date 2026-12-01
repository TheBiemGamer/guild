//! Score sync against a loopback server, through the status pass.

use serde_json::{Value, json};

use super::super::tests::{Setup, T, card, empty_page, items, page, results, s, setup, strings};
use super::super::{Feed, iso, millis, save_feed};
use crate::cache::db;
use crate::gamejournal::client::Me;
use crate::gamejournal::tests::logged_in;

impl Setup {
    fn score(&self, keys: &[&str], score: u8, at: i64) {
        db::write_score(&self.conn(), &strings(keys), score, at).unwrap();
    }

    fn shown(&self, key: &str) -> Option<String> {
        db::pref(&self.conn(), key, db::SCORE).unwrap()
    }
}

/// A feed row for a game with a score; `status` none for a game with only a score.
fn row(
    game: &str,
    status: Option<&str>,
    rating: Option<f64>,
    rated_at: i64,
    keys: &[&str],
) -> Value {
    json!({
        "gameId": game,
        "status": status,
        "at": status.map(|_| s(T)),
        "copyKeys": keys,
        "rating": rating,
        "ratedAt": s(rated_at),
    })
}

/// Game Journal's answer to a score item for a game without a status.
fn ack(game: &str, rating: Option<f64>, rated_at: i64, keys: &[&str]) -> Value {
    json!({
        "gameId": game, "status": null, "at": null, "stored": false, "copyKeys": keys,
        "rating": rating, "ratedAt": s(rated_at), "ratingStored": true,
    })
}

fn sent(keys: &[&str], rating: Option<u8>, at: i64) -> Value {
    json!({ "copyKeys": keys, "rating": rating, "ratedAt": s(at) })
}

#[test]
fn a_score_goes_up_with_its_time_and_a_clear_sends_null() {
    let t = setup();
    t.score(&["steam-1", "epic-A"], 7, T);
    // Cleared with nothing on Game Journal to clear: nothing to send.
    t.score(&["steam-2"], 0, T);
    let cards = || vec![card(&["steam-1", "epic-A"]), card(&["steam-2"])];
    let (_, requests) = t.sync(
        cards(),
        vec![
            empty_page(),
            results(vec![ack("g1", Some(7.0), T, &["steam-1", "epic-A"])]),
        ],
    );
    assert_eq!(requests.len(), 2);
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], Some(7), T)]
    );
    assert!(t.synced().is_some());
    // Agreed: the next sync only reads.
    let (_, requests) = t.sync(cards(), vec![empty_page()]);
    assert_eq!(requests.len(), 1);

    t.score(&["steam-1", "epic-A"], 0, T + 5);
    let (_, requests) = t.sync(
        cards(),
        vec![
            empty_page(),
            results(vec![ack("g1", None, T + 5, &["steam-1", "epic-A"])]),
        ],
    );
    assert_eq!(
        items(&requests[1]),
        [sent(&["steam-1", "epic-A"], None, T + 5)]
    );
    assert_eq!(t.shown("epic-A"), Some(format!("0:{}", T + 5)));
}

#[test]
fn scores_come_down_with_the_feed_also_for_games_with_only_a_score() {
    let t = setup();
    let (changed, requests) = t.sync(
        vec![card(&["steam-1"]), card(&["steam-2"]), card(&["steam-3"])],
        vec![page(
            json!([
                row("g1", None, Some(7.3), T, &["steam-1"]),
                row("g2", Some("BEATEN"), Some(9.0), T, &["steam-2"]),
                // Cleared on Game Journal and never scored here: nothing to show.
                row("g3", Some("PLAYING"), None, T, &["steam-3"]),
            ]),
            "c1",
            false,
        )],
    );
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating "));
    // 7.3 shows as 7 (3.5 stars) and isn't sent back.
    assert_eq!(requests.len(), 1);
    assert_eq!(t.shown("steam-1"), Some(format!("7:{T}")));
    assert_eq!(t.shown("steam-2"), Some(format!("9:{T}")));
    assert_eq!(t.shown("steam-3"), None);
    assert_eq!(
        db::pref(&t.conn(), "steam-2", db::STATUS).unwrap(),
        Some(format!("beaten:{T}"))
    );
    assert_eq!(db::pref(&t.conn(), "steam-1", db::STATUS).unwrap(), None);
    assert_eq!(changed, 4);
}

#[test]
fn a_cursor_saved_without_scores_reads_the_feed_in_full_once() {
    let t = setup();
    save_feed(
        &t.conn(),
        &Feed {
            scope: t.scope(),
            cursor: Some("old".into()),
            ..Feed::default()
        },
    )
    .unwrap();
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([row("g1", None, Some(6.0), T, &["steam-1"])]),
            "c1",
            false,
        )],
    );
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating "));
    assert_eq!(t.shown("steam-1"), Some(format!("6:{T}")));
    let (_, requests) = t.sync(vec![card(&["steam-1"])], vec![empty_page()]);
    assert!(requests[0].starts_with("GET /api/v1/statuses?include=rating&since=c1 "));
}

#[test]
fn the_newer_score_wins_both_ways_and_a_tie_goes_to_game_journal() {
    let t = setup();
    t.score(&["steam-1"], 8, T + 10);
    t.score(&["steam-2"], 8, T);
    t.score(&["steam-3"], 8, T);
    let cards = || vec![card(&["steam-1"]), card(&["steam-2"]), card(&["steam-3"])];
    let (changed, requests) = t.sync(
        cards(),
        vec![
            page(
                json!([
                    // Older than the local score that hasn't gone up yet: it doesn't win.
                    row("g1", None, Some(4.0), T, &["steam-1"]),
                    row("g2", None, Some(6.0), T + 5, &["steam-2"]),
                    row("g3", None, Some(2.0), T, &["steam-3"]),
                ]),
                "c1",
                false,
            ),
            results(vec![ack("g1", Some(8.0), T + 10, &["steam-1"])]),
        ],
    );
    assert_eq!(changed, 2);
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], Some(8), T + 10)]);
    assert_eq!(t.shown("steam-1"), Some(format!("8:{}", T + 10)));
    assert_eq!(t.shown("steam-2"), Some(format!("6:{}", T + 5)));
    assert_eq!(t.shown("steam-3"), Some(format!("2:{T}")));
}

#[test]
fn a_newer_score_in_the_answer_replaces_the_one_sent() {
    let t = setup();
    t.score(&["steam-1"], 8, T + 10);
    let (changed, _) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack("g1", Some(5.0), T + 20, &["steam-1"])]),
        ],
    );
    assert_eq!(changed, 1);
    assert_eq!(t.shown("steam-1"), Some(format!("5:{}", T + 20)));
}

#[test]
fn a_score_from_one_account_never_goes_to_another() {
    let t = setup();
    t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([row("g1", None, Some(9.0), T, &["steam-1"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(t.shown("steam-1"), Some(format!("9:{T}")));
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
    t.score(&["steam-1"], 4, T + 9);
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![
            empty_page(),
            results(vec![ack("g1", Some(4.0), T + 9, &["steam-1"])]),
        ],
    );
    assert_eq!(items(&requests[1]), [sent(&["steam-1"], Some(4), T + 9)]);
}

#[test]
#[ignore = "needs a local Game Journal: GAMEJOURNAL_LIVE=http://localhost:3100 and GAMEJOURNAL_LIVE_TOKEN"]
fn live_scores_round_trip() {
    use crate::gamejournal::client::{Client, Token};
    use crate::gamejournal::tests::{Test, session};
    use std::sync::Arc;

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
    let set = |s: &Test, keys: &[&str], score, at| {
        db::write_score(&db::open(&s.db).unwrap(), &strings(keys), score, at).unwrap();
    };
    let get = |s: &Test, key: &str| db::pref(&db::open(&s.db).unwrap(), key, db::SCORE).unwrap();
    let sync = |s: &Test, cards: Vec<super::Card>| {
        tauri::async_runtime::block_on(s.sync_statuses(cards, Arc::new(|_, _| true)))
    };
    let client = Client::new(&server, Some(Token::new(token.clone()))).unwrap();
    let on_server = |key: &str| {
        let all = tauri::async_runtime::block_on(client.statuses(None)).unwrap();
        all.statuses
            .into_iter()
            .find(|r| r.copy_keys.iter().any(|k| k == key))
            .map(|r| {
                (
                    r.status,
                    r.rating,
                    r.rated_at.as_deref().and_then(millis).map(|ms| ms / 1000),
                )
            })
    };
    let t = crate::library::unix_now() - 1000;
    let cards = || vec![card(&["steam-987650101", "epic-j2liveA"])];

    // A score on a game with no status goes up alone and comes down on the other PC.
    set(&a, &["steam-987650101", "epic-j2liveA"], 7, t);
    sync(&a, cards());
    assert_eq!(
        on_server("steam-987650101"),
        Some((None, Some(7.0), Some(t)))
    );
    assert!(a.synced_lately().is_some());
    sync(&b, cards());
    assert_eq!(get(&b, "epic-j2liveA"), Some(format!("7:{t}")));

    // A clear on b reaches a; an older local edit on a loses to it.
    set(&b, &["steam-987650101", "epic-j2liveA"], 0, t + 100);
    sync(&b, cards());
    assert_eq!(
        on_server("steam-987650101"),
        Some((None, None, Some(t + 100)))
    );
    set(&a, &["steam-987650101", "epic-j2liveA"], 9, t + 50);
    sync(&a, cards());
    assert_eq!(get(&a, "steam-987650101"), Some(format!("0:{}", t + 100)));

    // A rating with a decimal (as the web can give) shows as the nearest half star and isn't sent back.
    let item = serde_json::json!([{ "copyKeys": ["steam-987650101"], "rating": 7.3, "ratedAt": iso(t + 200) }]);
    let items = item.as_array().unwrap().clone();
    tauri::async_runtime::block_on(client.push_statuses(&items)).unwrap();
    sync(&a, cards());
    assert_eq!(get(&a, "steam-987650101"), Some(format!("7:{}", t + 200)));
    sync(&a, cards());
    assert_eq!(
        on_server("steam-987650101"),
        Some((None, Some(7.3), Some(t + 200)))
    );
}

#[test]
fn a_key_on_two_games_takes_the_newer_score() {
    let t = setup();
    let (changed, _) = t.sync(
        vec![card(&["steam-1", "epic-A"])],
        vec![page(
            json!([
                row("g2", None, Some(3.0), T + 5, &["epic-A"]),
                row("g1", None, Some(8.0), T, &["steam-1"]),
            ]),
            "c1",
            false,
        )],
    );
    assert_eq!(changed, 1);
    assert_eq!(t.shown("steam-1"), Some(format!("3:{}", T + 5)));
}

#[test]
fn a_clear_goes_up_only_over_a_score() {
    let t = setup();
    t.score(&["steam-1"], 0, T + 10);
    // Game Journal has it cleared already, at an older time: nothing to send.
    let (_, requests) = t.sync(
        vec![card(&["steam-1"])],
        vec![page(
            json!([row("g1", None, None, T, &["steam-1"])]),
            "c1",
            false,
        )],
    );
    assert_eq!(requests.len(), 1);
    assert!(t.synced().is_some());
}
