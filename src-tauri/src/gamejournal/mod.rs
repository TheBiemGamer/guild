//! Game Journal, the optional web journal Guild signs in to (`.superpowers/2026-11-30-gamejournal-sync.md`).
//! The token lives only in the keyring (`settings::gamejournal_token`); the profile is plain data in `settings`.

pub mod auth;
pub mod client;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rusqlite::Connection;

use crate::cache::db;
use crate::msg::Msg;
use crate::settings;
use client::Me;

/// One device sign-in at a time: each start or stop bumps the generation, and a sign-in that sees a newer one ends.
#[derive(Default)]
pub struct SignIns {
    generation: AtomicU64,
    stop: tokio::sync::Notify,
}

impl SignIns {
    /// Stops any running sign-in and returns the new one's generation.
    pub fn start(&self) -> u64 {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.stop.notify_waiters();
        generation
    }

    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    pub fn current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    /// Sleeps `pause` unless stopped first; true when `generation` should keep going.
    pub async fn wait(&self, generation: u64, pause: Duration) -> bool {
        if !self.current(generation) {
            return false;
        }
        let stopped = tokio::time::timeout(pause, self.stop.notified())
            .await
            .is_ok();
        !stopped && self.current(generation)
    }
}

pub fn profile(conn: &Connection) -> Option<Me> {
    let json = db::setting(conn, settings::GAMEJOURNAL_PROFILE).ok()??;
    serde_json::from_str(&json).ok()
}

pub fn set_profile(conn: &Connection, me: Option<&Me>) -> Result<(), Msg> {
    let json = me.map(|m| serde_json::to_string(m).expect("a profile serializes"));
    db::set_setting(conn, settings::GAMEJOURNAL_PROFILE, json.as_deref()).map_err(Msg::from)
}

/// Forgets the sign-in on this PC: the keyring entry first, then the profile and its avatar.
pub fn forget(conn: &Connection, avatar: &Path) -> Result<(), Msg> {
    settings::set_gamejournal_token(None)?;
    set_profile(conn, None)?;
    match fs_err::remove_file(avatar) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!("removing the Game Journal avatar: {e}")
        }
        _ => {}
    }
    Ok(())
}

/// Stores an avatar as a small JPEG; false when it isn't a PNG or JPEG or can't be written.
pub fn save_avatar(bytes: &[u8], dest: &Path) -> bool {
    let saved = image::load_from_memory(bytes).map(|img| {
        let small = image::DynamicImage::ImageRgb8(img.thumbnail(96, 96).to_rgb8());
        let tmp = dest.with_extension("tmp");
        fs_err::create_dir_all(dest.parent().unwrap_or(Path::new(".")))
            .map_err(image::ImageError::IoError)
            .and_then(|()| small.save_with_format(&tmp, image::ImageFormat::Jpeg))
            .and_then(|()| fs_err::rename(&tmp, dest).map_err(image::ImageError::IoError))
    });
    match saved {
        Ok(Ok(())) => true,
        Ok(Err(e)) | Err(e) => {
            tracing::warn!("Game Journal avatar: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("t.sqlite")).unwrap();
        (dir, conn)
    }

    #[test]
    fn profile_round_trips() {
        let (_dir, conn) = memory();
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
    fn a_new_start_or_a_stop_ends_the_running_sign_in() {
        let sign_ins = SignIns::default();
        let first = sign_ins.start();
        let second = sign_ins.start();
        assert!(!sign_ins.current(first) && sign_ins.current(second));
        tauri::async_runtime::block_on(async {
            assert!(!sign_ins.wait(first, Duration::from_millis(1)).await);
            assert!(sign_ins.wait(second, Duration::from_millis(1)).await);
            sign_ins.stop();
            assert!(!sign_ins.wait(second, Duration::from_millis(1)).await);
        });
    }

    #[test]
    fn avatars_are_stored_small() {
        let dir = tempfile::tempdir().unwrap();
        let mut png = Vec::new();
        image::RgbImage::new(300, 300)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let dest = dir.path().join("avatar.jpg");
        assert!(save_avatar(&png, &dest));
        let img = crate::cache::open_image(&dest).unwrap();
        assert_eq!((img.width(), img.height()), (96, 96));
        assert!(!save_avatar(b"<html>", &dir.path().join("other.jpg")));
    }

    #[test]
    #[ignore = "touches Windows Credential Manager"]
    fn forgetting_removes_the_keyring_entry() {
        let (dir, conn) = memory();
        let token = client::Token::new("test".into());
        settings::set_gamejournal_token(Some(&token)).unwrap();
        assert_eq!(settings::gamejournal_token(), Some(token));
        forget(&conn, &dir.path().join("avatar.jpg")).unwrap();
        assert_eq!(settings::gamejournal_token(), None);
    }
}
