//! Game Journal's art picks against a loopback server and the fake keyring.

use std::path::PathBuf;

use super::*;
use crate::gamejournal::client::Me;
use crate::gamejournal::testing::{closed_port, reply, serve, serve_on};
use crate::gamejournal::tests::{Test, logged_in, session, unauthorized};

struct Setup {
    dir: tempfile::TempDir,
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
    Setup { dir, session, port }
}

impl Setup {
    /// One `sync_artwork` per answer; returns whether each changed the picks, and the requests.
    fn syncs(&self, answers: Vec<String>) -> (Vec<bool>, Vec<String>) {
        let count = answers.len();
        let (_, server) = serve_on(self.port, answers);
        let changed = (0..count)
            .map(|_| tauri::async_runtime::block_on(self.session.sync_artwork()))
            .collect();
        (changed, server.join().unwrap())
    }
}

fn items(cover: Option<&str>, backdrop: Option<&str>) -> String {
    let json = serde_json::json!({ "items": [{
        "copyKeys": ["steam-268050", "epic-abc"],
        "coverUrl": cover,
        "backdropUrl": backdrop,
    }]});
    reply("200 OK", "ETag: \"v1\"\r\n", &json.to_string())
}

fn not_modified() -> String {
    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n".into()
}

fn store() -> Image {
    Image {
        path: Some(PathBuf::from(
            "/steam/librarycache/268050/library_600x900.jpg",
        )),
        url: Some("https://steam.example/268050/library_600x900.jpg".into()),
    }
}

#[test]
fn a_pick_replaces_the_store_art_of_every_copy() {
    let t = setup();
    let version = t.session.artwork_version();
    let (changed, _) = t.syncs(vec![items(Some("https://cdn.example/c1.jpg"), None)]);
    assert_eq!(changed, [true]);
    assert_eq!(t.session.artwork_version(), version + 1);
    let picks = t.session.artwork();
    for key in ["steam-268050", "epic-abc"] {
        let images = slot(&picks, key, "cover", &store());
        let (image, file) = &images[0];
        // Tried before the store's local file, which stays as the fallback.
        assert_eq!(image.path, None);
        assert_eq!(images[1], (store(), "cover".into()));
        assert_eq!(image.url.as_deref(), Some("https://cdn.example/c1.jpg"));
        assert!(file.starts_with("gj-cover-"), "{file}");
        // No backdrop pick: the store's hero stays.
        assert_eq!(
            slot(&picks, key, "hero", &store()),
            [(store(), "hero".into())]
        );
        assert_eq!(
            slot(&picks, key, "header", &store()),
            [(store(), "header".into())]
        );
    }
    assert_eq!(
        slot(&picks, "gog-1", "cover", &store()),
        [(store(), "cover".into())]
    );
}

#[test]
fn a_new_url_gets_a_new_file_and_a_removed_pick_falls_back() {
    let t = setup();
    let (changed, _) = t.syncs(vec![
        items(
            Some("https://cdn.example/c1.jpg"),
            Some("https://cdn.example/h1.jpg"),
        ),
        items(
            Some("https://cdn.example/c2.jpg"),
            Some("https://cdn.example/h1.jpg"),
        ),
        reply("200 OK", "ETag: \"v3\"\r\n", r#"{"items":[]}"#),
    ]);
    assert_eq!(changed, [true, true, true]);
    assert!(t.session.artwork().is_empty());
    assert_eq!(
        slot(&t.session.artwork(), "steam-268050", "cover", &store()),
        [(store(), "cover".into())]
    );

    let mut picks = Picks::new();
    let one = |url: &str| Pick {
        cover: Some(url.into()),
        hero: None,
    };
    picks.insert("steam-268050".into(), one("https://cdn.example/c1.jpg"));
    let first = slot(&picks, "steam-268050", "cover", &store())[0].1.clone();
    picks.insert("steam-268050".into(), one("https://cdn.example/c2.jpg"));
    let second = slot(&picks, "steam-268050", "cover", &store())[0].1.clone();
    assert_ne!(first, second);
    assert_ne!(first, "cover");
}

#[test]
fn not_modified_keeps_the_stored_picks_and_they_load_at_start() {
    let t = setup();
    let (changed, requests) = t.syncs(vec![
        items(Some("https://cdn.example/c1.jpg"), None),
        not_modified(),
    ]);
    assert_eq!(changed, [true, false]);
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("if-none-match: \"v1\"")
    );
    assert_eq!(t.session.artwork().len(), 2);

    // Offline at the next start: the stored picks apply.
    let again = crate::gamejournal::tests::session(&t.dir);
    again.load_artwork(&again.conn().unwrap());
    assert_eq!(again.artwork(), t.session.artwork());
}

#[test]
fn an_old_server_has_no_picks_and_a_401_logs_out() {
    let t = setup();
    let (changed, _) = t.syncs(vec![
        items(Some("https://cdn.example/c1.jpg"), None),
        reply("404 Not Found", "", "<html>Not found</html>"),
    ]);
    assert_eq!(changed, [true, true]);
    assert!(t.session.artwork().is_empty());

    let (changed, _) = t.syncs(vec![
        items(Some("https://cdn.example/c1.jpg"), None),
        unauthorized(),
    ]);
    assert_eq!(changed, [true, false]);
    assert!(t.session.artwork().is_empty());
    assert!(t.session.credential().unwrap().is_none());
}

#[test]
fn logging_out_forgets_the_picks() {
    let t = setup();
    t.syncs(vec![items(Some("https://cdn.example/c1.jpg"), None)]);
    let version = t.session.artwork_version();
    assert!(t.session.take().unwrap().is_some());
    assert!(t.session.artwork().is_empty());
    assert_eq!(t.session.artwork_version(), version + 1);
    let conn = t.session.conn().unwrap();
    assert!(stored(&conn).unwrap().is_none());

    // A row left behind by a failed delete doesn't apply while logged out.
    db::put_info(
        &conn,
        &row_key(),
        KIND,
        r#"{"scope":"x","etag":null,"picks":{"steam-1":{"cover":"https://c","hero":null}}}"#,
        0,
    )
    .unwrap();
    let again = crate::gamejournal::tests::session(&t.dir);
    again.load_artwork(&conn);
    assert!(again.artwork().is_empty());
}

#[test]
fn a_pick_that_cant_load_falls_back_to_the_store_art_of_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("library_600x900.jpg");
    std::fs::write(&local, b"x").unwrap();
    let store = Image {
        path: Some(local.clone()),
        url: None,
    };
    let mut picks = Picks::new();
    let down = format!("http://127.0.0.1:{}/c.jpg", closed_port());
    picks.insert(
        "steam-1".into(),
        Pick {
            cover: Some(down),
            hero: None,
        },
    );
    let images = slot(&picks, "steam-1", "cover", &store);
    let http = reqwest::Client::new();
    let found = tauri::async_runtime::block_on(resolve(&images, &http, &dir.path().join("art")));
    assert_eq!(found, Some(local));
}

#[test]
fn a_pick_that_answers_with_a_web_page_falls_back_to_the_store_art() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("library_hero.jpg");
    std::fs::write(&local, b"x").unwrap();
    let store = Image {
        path: Some(local.clone()),
        url: None,
    };
    let (origin, server) = serve(vec![reply("200 OK", "", "<html>gone</html>")]);
    let mut picks = Picks::new();
    picks.insert(
        "steam-1".into(),
        Pick {
            cover: None,
            hero: Some(format!("{origin}/hero.png")),
        },
    );
    let images = slot(&picks, "steam-1", "hero", &store);
    let http = reqwest::Client::new();
    let found = tauri::async_runtime::block_on(resolve(&images, &http, &dir.path().join("art")));
    server.join().unwrap();
    assert_eq!(found, Some(local));
}
