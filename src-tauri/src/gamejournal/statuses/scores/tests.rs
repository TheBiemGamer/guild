//! Score sync against a loopback server, through the status pass.

use serde_json::{Value, json};

use super::super::tests::{Setup, T, card, empty_page, items, page, results, s, setup, strings};
use super::super::{Feed, save_feed};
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
