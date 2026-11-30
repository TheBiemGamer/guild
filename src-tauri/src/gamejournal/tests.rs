//! The session lifecycle against a fake credential store and a loopback server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::testing::{after, closed_port, reply, serve};
use super::*;

#[derive(Default)]
struct Fake {
    value: Mutex<Option<String>>,
    /// The keyring can't be read or written.
    broken: AtomicBool,
}

impl CredentialStore for Fake {
    fn load(&self) -> Result<Option<String>, Msg> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(msg!(secretService, detail = "locked"));
        }
        Ok(self.value.lock().unwrap().clone())
    }

    fn save(&self, value: Option<&str>) -> Result<(), Msg> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(msg!(secretService, detail = "locked"));
        }
        *self.value.lock().unwrap() = value.map(str::to_owned);
        Ok(())
    }
}

fn session(dir: &tempfile::TempDir) -> Arc<Session<Fake>> {
    Arc::new(Session::new(
        Fake::default(),
        dir.path().join("t.sqlite"),
        dir.path().join("art"),
    ))
}

fn point_at(session: &Session<Fake>, origin: &str) {
    session.set_server(Some(origin)).unwrap();
}

fn credential(origin: &str, token: &str) -> Credential {
    Credential {
        origin: origin.into(),
        token: Token::new(token.into()),
    }
}

fn stored(session: &Session<Fake>) -> Option<Credential> {
    session.credential().unwrap()
}

/// Logs a credential in as a finished attempt would.
fn logged_in(session: &Session<Fake>, credential: &Credential) {
    let (id, _) = session.begin().unwrap();
    assert!(session.commit(id, credential).unwrap());
}

fn code_answer() -> String {
    reply(
        "200 OK",
        "",
        r#"{"device_code":"dev-1","user_code":"ABCDEFGH","verification_uri":"x","verification_uri_complete":"x","expires_in":600,"interval":1}"#,
    )
}

fn token_answer(token: &str) -> String {
    reply(
        "200 OK",
        "",
        &format!(
            r#"{{"access_token":"{token}","token_type":"Bearer","expires_in":2592000,"scope":""}}"#
        ),
    )
}

fn me_answer() -> String {
    reply(
        "200 OK",
        "",
        r#"{"id":"u1","username":"smoke2","displayName":"Smoke","avatarUrl":null}"#,
    )
}

fn unauthorized() -> String {
    reply(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"x"}}"#,
    )
}

#[test]
fn a_log_in_stores_the_credential_with_its_origin() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![code_answer(), token_answer("tok-1"), me_answer()]);
    point_at(&session, &origin);
    let codes = Mutex::new(Vec::new());
    let opened = Mutex::new(Vec::new());
    tauri::async_runtime::block_on(session.log_in(
        |code| codes.lock().unwrap().push(code),
        |url| opened.lock().unwrap().push(url.to_string()),
    ))
    .unwrap();
    server.join().unwrap();
    assert_eq!(stored(&session), Some(credential(&origin, "tok-1")));
    assert_eq!(codes.lock().unwrap()[0].user_code, "ABCD-EFGH");
    // Guild opens its own page on the origin it logs in to, not the server's `verification_uri_complete`.
    assert_eq!(
        *opened.lock().unwrap(),
        [format!("{origin}/device?user_code=ABCDEFGH")]
    );
    assert_eq!(session.profile().unwrap().username, "smoke2");
    assert!(session.page().is_none(), "the attempt is over");
}

#[test]
fn a_cancel_during_redemption_stores_nothing_and_revokes_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let canceller = Arc::clone(&session);
    let (origin, server) = serve(vec![
        code_answer().into(),
        after(move || canceller.cancel(), token_answer("tok-late")),
        reply("204 No Content", "", "").into(),
    ]);
    point_at(&session, &origin);
    let result = tauri::async_runtime::block_on(session.log_in(|_| {}, |_| {}));
    assert_eq!(result, Err(msg!(gameJournalLogInStopped)));
    assert_eq!(stored(&session), None);
    let requests = server.join().unwrap();
    assert!(requests[2].starts_with("DELETE /api/v1/session "));
    assert!(requests[2].to_ascii_lowercase().contains("bearer tok-late"));
}

#[test]
fn a_keyring_that_refuses_the_credential_revokes_it() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let breaker = Arc::clone(&session);
    let (origin, server) = serve(vec![
        code_answer().into(),
        after(
            move || breaker.store.broken.store(true, Ordering::SeqCst),
            token_answer("tok-2"),
        ),
        reply("204 No Content", "", "").into(),
    ]);
    point_at(&session, &origin);
    let result = tauri::async_runtime::block_on(session.log_in(|_| {}, |_| {}));
    assert_eq!(result, Err(msg!(secretService, detail = "locked")));
    assert!(server.join().unwrap()[2].starts_with("DELETE /api/v1/session "));
    session.store.broken.store(false, Ordering::SeqCst);
    assert_eq!(stored(&session), None);
}

#[test]
fn the_server_cannot_change_during_a_log_in_or_while_logged_in() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    session.begin().unwrap();
    assert_eq!(
        session.set_server(Some("https://journal.example.org")),
        Err(msg!(gameJournalLoggingIn))
    );
    session.cancel();
    logged_in(&session, &credential(client::DEFAULT_SERVER, "tok"));
    assert_eq!(
        session.set_server(Some("https://journal.example.org")),
        Err(msg!(gameJournalLogOutFirst))
    );
    session.forget(None).unwrap();
    session
        .set_server(Some("https://journal.example.org"))
        .unwrap();
}

#[test]
fn a_stale_401_never_touches_a_newer_log_in() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![after(
        {
            let session = Arc::clone(&session);
            move || {
                // Logged out and in again while the old token's request was out.
                session.forget(None).unwrap();
                logged_in(&session, &credential(client::DEFAULT_SERVER, "new"));
            }
        },
        unauthorized(),
    )]);
    logged_in(&session, &credential(&origin, "old"));
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(
        stored(&session),
        Some(credential(client::DEFAULT_SERVER, "new"))
    );
    assert!(!session.attention());
}

#[test]
fn a_401_after_logging_out_raises_no_dot() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![after(
        {
            let session = Arc::clone(&session);
            move || {
                session.forget(None).unwrap();
            }
        },
        unauthorized(),
    )]);
    logged_in(&session, &credential(&origin, "tok"));
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert!(!session.attention());
}

#[test]
fn a_401_logs_out_and_the_dot_lasts_until_dismissed_or_a_log_in() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![unauthorized()]);
    logged_in(&session, &credential(&origin, "tok"));
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(stored(&session), None);
    assert!(session.attention());
    // A restart reads it back.
    let again = self::session(&dir);
    again.load_attention(&again.conn().unwrap());
    assert!(again.attention());
    again.set_attention(false);
    let third = self::session(&dir);
    third.load_attention(&third.conn().unwrap());
    assert!(!third.attention());
    // A log-in clears it too.
    third.set_attention(true);
    logged_in(&third, &credential(client::DEFAULT_SERVER, "tok"));
    assert!(!third.attention());
}

#[test]
fn logging_out_forgets_locally_when_the_server_is_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let origin = format!("http://127.0.0.1:{}", closed_port());
    logged_in(&session, &credential(&origin, "tok"));
    tauri::async_runtime::block_on(session.log_out()).unwrap();
    assert_eq!(stored(&session), None);
}

#[test]
fn logging_out_with_a_locked_keyring_is_an_error_not_a_success() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    session.store.broken.store(true, Ordering::SeqCst);
    assert!(tauri::async_runtime::block_on(session.log_out()).is_err());
}

#[test]
fn a_credential_for_an_origin_this_build_refuses_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    for json in [
        r#"{"origin":"ftp://journal.biem.cloud","token":"t"}"#,
        r#"{"origin":"https://journal.biem.cloud/app","token":"t"}"#,
        r#"{"origin":"https://journal.biem.cloud","token":""}"#,
        "bare-token",
    ] {
        session.store.save(Some(json)).unwrap();
        assert_eq!(stored(&session), None, "{json}");
    }
    let good = credential(client::DEFAULT_SERVER, "secret-token");
    assert!(!format!("{good:?}").contains("secret"));
    session.store.save(Some(&good.to_json())).unwrap();
    assert_eq!(stored(&session), Some(good));
}

#[test]
fn profile_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::open(&dir.path().join("t.sqlite")).unwrap();
    assert_eq!(profile(&conn), None);
    let me = Me {
        id: "u1".into(),
        username: "smoke2".into(),
        display_name: "Smoke".into(),
        avatar_url: None,
    };
    set_profile(&conn, Some(&me)).unwrap();
    assert_eq!(profile(&conn), Some(me));
    set_profile(&conn, None).unwrap();
    assert_eq!(profile(&conn), None);
}

#[test]
fn avatars_are_small_named_by_url_and_never_stale() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let mut png = Vec::new();
    image::RgbImage::new(300, 300)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let me = |url: &str| Me {
        id: "u1".into(),
        username: "u".into(),
        display_name: "U".into(),
        avatar_url: Some(url.into()),
    };
    let first = session.avatar_file("https://cdn.discordapp.com/a.png");
    session.save_profile(
        0,
        &me("https://cdn.discordapp.com/a.png"),
        Some(png.clone()),
    );
    let img = crate::cache::open_image(&first).unwrap();
    assert_eq!((img.width(), img.height()), (96, 96));
    // A new URL whose fetch failed shows no picture rather than the old one.
    session.save_profile(0, &me("https://cdn.discordapp.com/b.png"), None);
    assert!(!first.exists());
    assert!(
        !session
            .avatar_file("https://cdn.discordapp.com/b.png")
            .exists()
    );
    // Not a PNG or JPEG, or too large a side.
    assert!(!save_avatar(b"<html>", &dir.path().join("x.jpg")));
    let mut wide = Vec::new();
    image::GrayImage::new(5000, 1)
        .write_to(
            &mut std::io::Cursor::new(&mut wide),
            image::ImageFormat::Png,
        )
        .unwrap();
    assert!(!save_avatar(&wide, &dir.path().join("y.jpg")));
}

#[test]
#[ignore = "touches the OS keyring (Credential Manager, or the Secret Service on Linux)"]
fn the_keyring_round_trips_and_forgets() {
    let dir = tempfile::tempdir().unwrap();
    let session = Arc::new(Session::new(
        Keyring,
        dir.path().join("t.sqlite"),
        dir.path().join("art"),
    ));
    let good = credential(client::DEFAULT_SERVER, "test");
    Keyring.save(Some(&good.to_json())).unwrap();
    assert_eq!(session.credential().unwrap(), Some(good));
    session.forget(None).unwrap();
    assert_eq!(session.credential().unwrap(), None);
}
