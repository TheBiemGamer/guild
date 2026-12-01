//! The session lifecycle against a fake credential store and a loopback server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Instant;

use super::testing::{after, closed_port, reply, serve};
use super::*;

#[derive(Default)]
pub(super) struct Fake {
    value: Mutex<Option<String>>,
    /// The keyring can't be read or written.
    locked: AtomicBool,
    /// It reads but refuses writes.
    read_only: AtomicBool,
    /// A save waits here, as behind a keyring unlock prompt: the first barrier says it arrived, the second lets it
    /// go on.
    gate: Mutex<Option<Arc<(Barrier, Barrier)>>>,
}

impl CredentialStore for Fake {
    fn load(&self) -> Result<Option<String>, Msg> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(msg!(secretService, detail = "locked"));
        }
        Ok(self.value.lock().unwrap().clone())
    }

    fn save(&self, value: Option<&str>) -> Result<(), Msg> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.0.wait();
            gate.1.wait();
        }
        if self.locked.load(Ordering::SeqCst) || self.read_only.load(Ordering::SeqCst) {
            return Err(msg!(secretService, detail = "locked"));
        }
        *self.value.lock().unwrap() = value.map(str::to_owned);
        Ok(())
    }
}

pub(super) type Test = Arc<Session<Fake>>;

pub(super) fn session(dir: &tempfile::TempDir) -> Test {
    Arc::new(Session::new(
        Fake::default(),
        dir.path().join("t.sqlite"),
        &dir.path().join("art"),
    ))
}

/// The stored origin and token.
fn stored(session: &Session<Fake>) -> Option<(String, String)> {
    session
        .credential()
        .unwrap()
        .map(|c| (c.origin, c.token.expose().to_string()))
}

fn pair(origin: &str, token: &str) -> Option<(String, String)> {
    Some((origin.into(), token.into()))
}

/// Logs a credential in as a finished attempt would; returns it.
pub(super) fn logged_in(session: &Session<Fake>, origin: &str, token: &str) -> Credential {
    let id = session.reserve();
    session.begin(id, Some(origin)).unwrap();
    let credential = Credential::new(origin, Token::new(token.into()));
    assert!(session.commit(id, &credential).unwrap());
    credential
}

fn log_in(session: &Test, origin: &str) -> Result<(), Msg> {
    let id = session.reserve();
    tauri::async_runtime::block_on(session.log_in(id, Some(origin.into()), |_| {}, |_| {}))
}

fn code_answer() -> String {
    reply(
        "200 OK",
        "",
        r#"{"device_code":"dev-1","user_code":"ABCDEFGH","verification_uri":"x","verification_uri_complete":"https://elsewhere.example/device","expires_in":600,"interval":1}"#,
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

pub(super) fn me_answer(name: &str) -> String {
    reply(
        "200 OK",
        "",
        &format!(r#"{{"id":"u1","username":"{name}","displayName":"Smoke","avatarUrl":null}}"#),
    )
}

pub(super) fn unauthorized() -> String {
    reply(
        "401 Unauthorized",
        "",
        r#"{"error":{"code":"unauthorized","message":"x"}}"#,
    )
}

fn no_content() -> String {
    reply("204 No Content", "", "")
}

#[test]
fn a_log_in_stores_the_credential_with_its_origin_and_opens_guilds_own_page() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![
        code_answer(),
        token_answer("tok-1"),
        me_answer("smoke2"),
    ]);
    let codes = Mutex::new(Vec::new());
    let opened = Mutex::new(Vec::new());
    let id = session.reserve();
    tauri::async_runtime::block_on(session.log_in(
        id,
        Some(format!("{origin}/")),
        |code| codes.lock().unwrap().push(code),
        |url| opened.lock().unwrap().push(url.to_string()),
    ))
    .unwrap();
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(stored(&session), pair(&origin, "tok-1"));
    assert_eq!(session.server().unwrap(), origin);
    assert_eq!(codes.lock().unwrap()[0].user_code, "ABCD-EFGH");
    assert_eq!(
        *opened.lock().unwrap(),
        [format!("{origin}/device?user_code=ABCDEFGH")]
    );
    let credential = session.credential().unwrap().unwrap();
    assert_eq!(session.profile(&credential).unwrap().username, "smoke2");
    assert!(!session.alive(id) && session.page(id).is_none());
}

#[test]
fn a_bad_address_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    assert_eq!(
        log_in(&session, "journal.example.org"),
        Err(msg!(gameJournalBadServer))
    );
    assert_eq!(session.active.load(Ordering::SeqCst), 0);
    assert_eq!(session.server().unwrap(), DEFAULT_SERVER);
}

#[test]
fn a_cancel_during_redemption_stores_nothing_and_revokes_the_late_token() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let id = session.reserve();
    let canceller = Arc::clone(&session);
    let (origin, server) = serve(vec![
        code_answer().into(),
        after(move || canceller.cancel(id), token_answer("tok-late")),
        no_content().into(),
    ]);
    let result = tauri::async_runtime::block_on(session.log_in(id, Some(origin), |_| {}, |_| {}));
    assert_eq!(result, Err(msg!(gameJournalLogInStopped)));
    tauri::async_runtime::block_on(session.drain());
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
            move || breaker.store.read_only.store(true, Ordering::SeqCst),
            token_answer("tok-2"),
        ),
        no_content().into(),
    ]);
    assert_eq!(
        log_in(&session, &origin),
        Err(msg!(secretService, detail = "locked"))
    );
    tauri::async_runtime::block_on(session.drain());
    assert!(server.join().unwrap()[2].starts_with("DELETE /api/v1/session "));
    session.store.read_only.store(false, Ordering::SeqCst);
    assert_eq!(stored(&session), None);
}

#[test]
fn a_newer_start_wins_over_an_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (older, newer) = (session.reserve(), session.reserve());
    session.begin(older, None).unwrap();
    session.begin(newer, None).unwrap();
    assert!(!session.alive(older) && session.alive(newer));
    // A start queued behind a newer one never runs.
    let (late, latest) = (session.reserve(), session.reserve());
    session.begin(latest, None).unwrap();
    assert_eq!(
        session.begin(late, None),
        Err(msg!(gameJournalLogInStopped))
    );
    // An old view's cancel leaves the newer attempt alone.
    session.cancel(older);
    assert!(session.alive(latest));
}

#[test]
fn a_cancel_or_a_hidden_window_before_a_queued_start_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let id = session.reserve();
    session.cancel(id);
    assert_eq!(session.begin(id, None), Err(msg!(gameJournalLogInStopped)));
    let id = session.reserve();
    session.stop_all();
    assert_eq!(session.begin(id, None), Err(msg!(gameJournalLogInStopped)));
    let fresh = session.reserve();
    session.begin(fresh, None).unwrap();
}

#[test]
fn a_log_in_while_logged_in_or_with_a_locked_keyring_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    logged_in(&session, DEFAULT_SERVER, "tok");
    let id = session.reserve();
    assert_eq!(
        session.begin(id, Some("https://journal.example.org")),
        Err(msg!(gameJournalLogOutFirst))
    );
    assert_eq!(session.server().unwrap(), DEFAULT_SERVER);
    session.store.locked.store(true, Ordering::SeqCst);
    assert_eq!(
        session.begin(session.reserve(), None),
        Err(msg!(secretService, detail = "locked"))
    );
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
                session.take().unwrap();
                logged_in(&session, DEFAULT_SERVER, "new");
            }
        },
        unauthorized(),
    )]);
    logged_in(&session, &origin, "old");
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(stored(&session), pair(DEFAULT_SERVER, "new"));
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
                session.take().unwrap();
            }
        },
        unauthorized(),
    )]);
    logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert!(!session.attention());
}

#[test]
fn only_an_http_401_logs_out() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![reply(
        "403 Forbidden",
        "",
        r#"{"error":{"code":"unauthorized","message":"x"}}"#,
    )]);
    logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(stored(&session), pair(&origin, "tok"));
}

#[test]
fn a_401_logs_out_and_the_dot_lasts_until_dismissed_or_a_log_in() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![unauthorized()]);
    logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(stored(&session), None);
    assert!(session.attention());
    // A restart reads it back.
    let again = self::session(&dir);
    again.load_attention(&again.conn().unwrap());
    assert!(again.attention());
    again.dismiss();
    let third = self::session(&dir);
    third.load_attention(&third.conn().unwrap());
    assert!(!third.attention());
    // A log-in clears it too.
    third.set_dot(true);
    logged_in(&third, DEFAULT_SERVER, "tok");
    assert!(!third.attention());
}

#[test]
fn a_401_the_keyring_refuses_is_latched_and_retried() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (origin, server) = serve(vec![unauthorized()]);
    logged_in(&session, &origin, "tok");
    session.store.read_only.store(true, Ordering::SeqCst);
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(
        session.latched(),
        Some(msg!(secretService, detail = "locked"))
    );
    assert!(!session.attention());
    // The next refresh retries without asking the server again.
    session.store.read_only.store(false, Ordering::SeqCst);
    tauri::async_runtime::block_on(session.refresh());
    assert_eq!(stored(&session), None);
    assert!(session.attention() && session.latched().is_none());
}

#[test]
fn refreshes_coalesce_only_within_one_generation() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    // Two refreshes at once for one log-in ask the server once.
    let (origin, server) = serve(vec![me_answer("first")]);
    let credential = logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(async {
        tokio::join!(session.refresh(), session.refresh());
    });
    server.join().unwrap();
    assert_eq!(session.profile(&credential).unwrap().username, "first");
    // A new log-in while a refresh was out: its answer is dropped, and the next refresh asks again.
    let here = Arc::new(Mutex::new(String::new()));
    let (origin, server) = serve(vec![
        after(
            {
                let session = Arc::clone(&session);
                let here = Arc::clone(&here);
                move || {
                    session.take().unwrap();
                    logged_in(&session, &here.lock().unwrap(), "tok-b");
                }
            },
            me_answer("stale"),
        ),
        me_answer("second").into(),
    ]);
    here.lock().unwrap().clone_from(&origin);
    session.take().unwrap();
    logged_in(&session, &origin, "tok-a");
    tauri::async_runtime::block_on(session.refresh());
    let newer = session.credential().unwrap().unwrap();
    assert_eq!(session.profile(&newer), None);
    tauri::async_runtime::block_on(session.refresh());
    server.join().unwrap();
    assert_eq!(session.profile(&newer).unwrap().username, "second");
}

#[test]
fn logging_out_forgets_locally_before_asking_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let checker = Arc::clone(&session);
    let forgotten = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&forgotten);
    let (origin, server) = serve(vec![after(
        move || seen.store(stored(&checker).is_none(), Ordering::SeqCst),
        no_content(),
    )]);
    logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(async {
        session.log_out().await.unwrap();
        session.drain().await;
    });
    assert!(server.join().unwrap()[0].starts_with("DELETE /api/v1/session "));
    assert!(forgotten.load(Ordering::SeqCst));
}

#[test]
fn logging_out_forgets_locally_when_the_server_is_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let origin = format!("http://127.0.0.1:{}", closed_port());
    logged_in(&session, &origin, "tok");
    tauri::async_runtime::block_on(async {
        session.log_out().await.unwrap();
        session.drain().await;
    });
    assert_eq!(stored(&session), None);
}

#[test]
fn logging_out_with_a_locked_keyring_is_an_error_not_a_success() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    session.store.locked.store(true, Ordering::SeqCst);
    assert!(tauri::async_runtime::block_on(session.log_out()).is_err());
}

#[test]
fn a_credential_for_an_origin_this_build_refuses_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    for json in [
        r#"{"origin":"ftp://journal.biem.cloud","token":"t","id":"1"}"#,
        r#"{"origin":"https://journal.biem.cloud/app","token":"t","id":"1"}"#,
        r#"{"origin":"https://journal.biem.cloud","token":"","id":"1"}"#,
        r#"{"origin":"https://journal.biem.cloud","token":"t"}"#,
        "bare-token",
    ] {
        session.store.save(Some(json)).unwrap();
        assert_eq!(stored(&session), None, "{json}");
    }
    let good = Credential::new(DEFAULT_SERVER, Token::new("secret-token".into()));
    assert!(!format!("{good:?}").contains("secret"));
    session.store.save(Some(&good.to_json())).unwrap();
    assert_eq!(session.credential().unwrap(), Some(good));
}

#[test]
fn debug_and_test_builds_keep_their_own_state() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    assert_eq!(profile_key(), "gamejournal_profile_test");
    assert_eq!(dot_key(), "gamejournal_signed_out_test");
    assert_eq!(server_key(), "gamejournal_server_test");
    assert!(
        session
            .avatar_file("x")
            .starts_with(dir.path().join("art").join("gamejournal_test"))
    );
    // Another build's profile row is not this build's.
    let conn = session.conn().unwrap();
    db::set_setting(&conn, "gamejournal_profile", Some("{}")).unwrap();
    let credential = logged_in(&session, DEFAULT_SERVER, "tok");
    assert_eq!(session.profile(&credential), None);
}

#[test]
fn a_profile_belongs_to_the_credential_it_was_read_with() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let first = logged_in(&session, DEFAULT_SERVER, "a");
    let me = Me {
        id: "u1".into(),
        username: "smoke2".into(),
        display_name: "Smoke".into(),
        avatar_url: None,
    };
    session.save_profile(
        session.generation.load(Ordering::SeqCst),
        &first.id,
        &me,
        None,
    );
    assert_eq!(session.profile(&first), Some(me));
    let other = Credential::new(DEFAULT_SERVER, Token::new("a".into()));
    assert_eq!(session.profile(&other), None);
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
        "c",
        &me("https://cdn.discordapp.com/a.png"),
        small_avatar(&png),
    );
    let img = crate::cache::open_image(&first).unwrap();
    assert_eq!((img.width(), img.height()), (96, 96));
    // A new URL whose fetch failed shows no picture rather than the old one.
    session.save_profile(0, "c", &me("https://cdn.discordapp.com/b.png"), None);
    assert!(!first.exists());
    assert!(
        !session
            .avatar_file("https://cdn.discordapp.com/b.png")
            .exists()
    );
    // Not a PNG or JPEG, or too large a side.
    assert_eq!(small_avatar(b"<html>"), None);
    let mut wide = Vec::new();
    image::GrayImage::new(5000, 1)
        .write_to(
            &mut std::io::Cursor::new(&mut wide),
            image::ImageFormat::Png,
        )
        .unwrap();
    assert_eq!(small_avatar(&wide), None);
}

#[test]
#[ignore = "touches the OS keyring (Credential Manager, or the Secret Service on Linux)"]
fn the_keyring_round_trips_and_forgets() {
    let dir = tempfile::tempdir().unwrap();
    let session = Arc::new(Session::new(
        Keyring,
        dir.path().join("t.sqlite"),
        &dir.path().join("art"),
    ));
    let good = Credential::new(DEFAULT_SERVER, Token::new("test".into()));
    Keyring.save(Some(&good.to_json())).unwrap();
    assert_eq!(session.credential().unwrap(), Some(good));
    session.take().unwrap();
    assert_eq!(session.credential().unwrap(), None);
}

fn gate(session: &Session<Fake>) -> Arc<(Barrier, Barrier)> {
    let gate = Arc::new((Barrier::new(2), Barrier::new(2)));
    *session.store.gate.lock().unwrap() = Some(Arc::clone(&gate));
    gate
}

#[test]
fn a_cancel_during_a_slow_keyring_write_still_wins() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let id = session.reserve();
    session.begin(id, None).unwrap();
    session.set_dot(true);
    let gate = gate(&session);
    let committing = {
        let session = Arc::clone(&session);
        std::thread::spawn(move || {
            session.commit(id, &Credential::new(DEFAULT_SERVER, Token::new("t".into())))
        })
    };
    gate.0.wait();
    session.cancel(id);
    gate.1.wait();
    assert_eq!(committing.join().unwrap(), Ok(false));
    assert_eq!(stored(&session), None);
    assert!(session.attention(), "a stopped log-in leaves the dot alone");
}

#[test]
fn a_losing_attempt_never_saves_its_server() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (older, newer) = (session.reserve(), session.reserve());
    session
        .begin(newer, Some("https://one.example.org"))
        .unwrap();
    assert_eq!(
        session.begin(older, Some("https://two.example.org")),
        Err(msg!(gameJournalLogInStopped))
    );
    assert_eq!(session.server().unwrap(), "https://one.example.org");
}

#[test]
fn a_stop_during_the_poll_wait_ends_it_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    // Only the code: a poll would find no answer.
    let (origin, server) = serve(vec![code_answer()]);
    let id = session.reserve();
    let stopper = Arc::clone(&session);
    // Timed from the stop, not the start: a slow CI runner spends its own time on the code request.
    let stopped = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let stopped_at = Arc::clone(&stopped);
    let result = tauri::async_runtime::block_on(session.log_in(
        id,
        Some(origin),
        |_| {},
        move |_| {
            let stopper = Arc::clone(&stopper);
            let stopped_at = Arc::clone(&stopped_at);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                *stopped_at.lock().unwrap() = Some(Instant::now());
                stopper.cancel(id);
            });
        },
    ));
    assert_eq!(result, Err(msg!(gameJournalLogInStopped)));
    let since_stop = stopped.lock().unwrap().expect("stopped").elapsed();
    assert!(
        since_stop < Duration::from_millis(700),
        "the 1 s wait was cut short: {since_stop:?} after the stop"
    );
    server.join().unwrap();
}

#[test]
fn draining_waits_for_a_stopped_poll_to_revoke_its_token() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    let (asked_tx, asked_rx) = std::sync::mpsc::channel();
    let revoked = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&revoked);
    let (origin, server) = serve(vec![
        code_answer().into(),
        after(
            move || {
                asked_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
            },
            token_answer("tok-exit"),
        ),
        after(move || seen.store(true, Ordering::SeqCst), no_content()),
    ]);
    let id = session.reserve();
    tauri::async_runtime::block_on(async {
        let (result, ()) = tokio::join!(session.log_in(id, Some(origin), |_| {}, |_| {}), async {
            let rx = asked_rx;
            tauri::async_runtime::spawn_blocking(move || rx.recv().unwrap())
                .await
                .unwrap();
            session.stop_all();
            session.drain().await;
            assert!(revoked.load(Ordering::SeqCst));
        });
        assert_eq!(result, Err(msg!(gameJournalLogInStopped)));
    });
    server.join().unwrap();
}

#[test]
fn draining_waits_for_a_log_out_held_by_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(&dir);
    logged_in(
        &session,
        &format!("http://127.0.0.1:{}", closed_port()),
        "tok",
    );
    let gate = gate(&session);
    let out = {
        let session = Arc::clone(&session);
        tauri::async_runtime::spawn(async move { session.log_out().await })
    };
    gate.0.wait();
    tauri::async_runtime::block_on(async {
        let early = tokio::time::timeout(Duration::from_millis(100), session.drain()).await;
        assert!(early.is_err(), "the log-out is still running");
    });
    gate.1.wait();
    tauri::async_runtime::block_on(async {
        out.await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(5), session.drain())
            .await
            .unwrap();
    });
    assert_eq!(stored(&session), None);
}
