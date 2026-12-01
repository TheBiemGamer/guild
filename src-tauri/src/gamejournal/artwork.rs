//! Cover and hero art chosen on Game Journal, shown over the store's art while logged in. The last answer is kept in
//! `info` (cache only) with its ETag, so it applies at start without the network; logging out forgets it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::client::{Artwork, ArtworkItem, Client};
use super::statuses::Stop;
use super::{CredentialStore, Session, key, profile_key};
use crate::cache::db;
use crate::library::{Error, Image};

const KIND: &str = "gj-artwork";

/// Game Journal's art for one copy key; `None` keeps the store's for that slot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub cover: Option<String>,
    pub hero: Option<String>,
}

/// Picks by copy key.
pub type Picks = HashMap<String, Pick>;

#[derive(Serialize, Deserialize)]
struct Stored {
    scope: String,
    etag: Option<String>,
    picks: Picks,
}

#[derive(Default)]
pub struct Memory {
    picks: Mutex<Arc<Picks>>,
    /// Raised whenever `picks` changes, so the UI asks for covers again.
    version: AtomicU64,
}

fn row_key() -> String {
    key("gamejournal")
}

fn stored(conn: &Connection) -> Result<Option<Stored>, Error> {
    let json: Option<String> = conn
        .query_row(
            "SELECT json FROM info WHERE key = ?1 AND kind = ?2",
            [row_key().as_str(), KIND],
            |r| r.get(0),
        )
        .optional()?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

pub(super) fn forget(conn: &Connection) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM info WHERE key = ?1 AND kind = ?2",
        [row_key().as_str(), KIND],
    )?;
    Ok(())
}

/// The answer's items by copy key, keeping only URLs Guild may fetch (`Client::art_url`).
fn picks(client: &Client, items: Vec<ArtworkItem>) -> Picks {
    let mut picks = Picks::new();
    for item in items {
        let pick = Pick {
            cover: item.cover_url.and_then(|u| client.art_url(&u)),
            hero: item.backdrop_url.and_then(|u| client.art_url(&u)),
        };
        if pick == Pick::default() {
            continue;
        }
        for copy in item.copy_keys {
            picks.insert(copy, pick.clone());
        }
    }
    picks
}

/// The images to try for `slot` (`cover`, `hero` or `header`) of copy `key`, each with the file name it is cached
/// under: the pick first, named by its URL so a new pick downloads fresh, then the store's own.
pub fn slot(picks: &Picks, key: &str, slot: &str, store: &Image) -> Vec<(Image, String)> {
    let pick = picks.get(key).and_then(|p| match slot {
        "cover" => p.cover.as_deref(),
        "hero" => p.hero.as_deref(),
        _ => None,
    });
    let mut images = Vec::with_capacity(2);
    if let Some(url) = pick {
        use sha2::{Digest, Sha256};
        let hash = crate::tools::hex(&Sha256::digest(url.as_bytes()));
        let image = Image {
            path: None,
            url: Some(url.to_owned()),
        };
        images.push((image, format!("gj-{slot}-{}", &hash[..16])));
    }
    images.push((store.clone(), slot.to_owned()));
    images
}

/// The first of `images` (from `slot`) that resolves to a local file under `dir`.
pub async fn resolve(
    images: &[(Image, String)],
    http: &reqwest::Client,
    dir: &Path,
) -> Option<PathBuf> {
    for (image, file) in images {
        let Some(path) = crate::cache::resolve(image, http, dir.join(file)).await else {
            continue;
        };
        // A pick URL can answer 200 with a web page; only the header is read, so this stays cheap.
        if file.starts_with("gj-") && !is_image(&path) {
            tracing::warn!("art pick {}: not an image", path.display());
            continue;
        }
        return Some(path);
    }
    None
}

fn is_image(path: &Path) -> bool {
    image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .is_ok_and(|r| r.format().is_some())
}

impl<S: CredentialStore> Session<S> {
    /// Game Journal's picks; empty while logged out.
    pub fn artwork(&self) -> Arc<Picks> {
        Arc::clone(&self.artwork.picks.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn artwork_version(&self) -> u64 {
        self.artwork.version.load(Ordering::SeqCst)
    }

    fn set_picks(&self, picks: Picks) -> bool {
        let mut current = self.artwork.picks.lock().unwrap_or_else(|e| e.into_inner());
        if **current == picks {
            return false;
        }
        *current = Arc::new(picks);
        self.artwork.version.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// At start: the stored picks, when a log-in's profile is stored too.
    pub fn load_artwork(&self, conn: &Connection) {
        if db::setting(conn, &profile_key()).ok().flatten().is_none() {
            return;
        }
        match stored(conn) {
            Ok(Some(s)) => _ = self.set_picks(s.picks),
            Ok(None) => {}
            Err(e) => tracing::warn!("reading Game Journal art: {e}"),
        }
    }

    /// Call with `life` held.
    pub(super) fn clear_artwork(&self) {
        self.set_picks(Picks::new());
    }

    /// Reads Game Journal's art picks while logged in, sending the stored ETag for the same account. True when the
    /// picks changed. Quiet: a failure is logged and keeps the stored picks, and a 401 logs out.
    pub async fn sync_artwork(self: &Arc<Self>) -> bool {
        let (generation, credential) = self.run(Self::snapshot).await;
        let credential = match credential {
            Ok(Some(c)) => c,
            Ok(None) => return false,
            Err(e) => {
                tracing::warn!("reading the Game Journal log-in: {e}");
                return false;
            }
        };
        let scope = {
            let c = credential.clone();
            let Some(scope) = self.run(move |s| s.scope(&c)).await else {
                return false;
            };
            scope
        };
        let client = match Client::new(&credential.origin, Some(credential.token)) {
            Ok(client) => client,
            Err(e) => {
                tracing::warn!("Game Journal client: {e}");
                return false;
            }
        };
        let etag = {
            let scope = scope.clone();
            self.run(move |s| {
                s.conn()
                    .ok()
                    .and_then(|conn| stored(&conn).ok().flatten())
                    .filter(|stored| stored.scope == scope)
                    .and_then(|stored| stored.etag)
            })
            .await
        };
        let result = match client.artwork(etag.as_deref()).await {
            Ok(Artwork::Unchanged) => Ok(false),
            Ok(Artwork::Changed { etag, items }) => {
                let picks = picks(&client, items);
                self.run(move |s| {
                    s.apply(generation, |tx| {
                        let json = serde_json::to_string(&Stored {
                            scope,
                            etag,
                            picks: picks.clone(),
                        })
                        .expect("art picks serialize");
                        db::put_info(tx, &row_key(), KIND, &json, crate::library::unix_now())?;
                        // Under `life`, so a log-out meanwhile can't be undone by these picks.
                        Ok(s.set_picks(picks))
                    })
                })
                .await
            }
            Err(e) => Err(Stop::Api(e)),
        };
        match result {
            Ok(changed) => changed,
            Err(stop) => {
                self.stopped_sync(generation, stop).await;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
