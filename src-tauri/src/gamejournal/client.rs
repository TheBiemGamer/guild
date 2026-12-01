//! The one HTTP client for Game Journal: `/api/v1` with the bearer token, and the device log-in under `/api/auth`.
//! Server text never reaches the owner; errors become message codes (`ApiError`).

use std::fmt;
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, ETAG, HeaderMap, IF_NONE_MATCH};
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;

use crate::msg::Msg;

pub const DEFAULT_SERVER: &str = "https://journal.biem.cloud";
const CLIENT_ID: &str = "guild";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Where Game Journal's avatars live besides the server itself: Steam's (`avatarfull`) and Discord's.
const AVATAR_HOSTS: &[&str] = &[
    "avatars.steamstatic.com",
    "avatars.akamai.steamstatic.com",
    "avatars.cloudflare.steamstatic.com",
    "avatars.fastly.steamstatic.com",
    "cdn.discordapp.com",
];
const AVATAR_MAX_BYTES: usize = 5 << 20;

/// The session token. Its `Debug` hides the value, and it has no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

/// What a Game Journal call can fail with. Never carries the server's own text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Unauthorized,
    /// Seconds from `Retry-After` (or Better Auth's `X-Retry-After`), when the server sent it.
    RateLimited {
        retry_after: Option<u64>,
    },
    NotFound,
    InvalidInput,
    Conflict,
    CursorExpired,
    PayloadTooLarge,
    Internal,
    /// No answer: offline, DNS, refused, timed out.
    Unreachable,
    /// An answer Guild doesn't understand (not JSON, a redirect, an unknown status).
    BadAnswer,
}

impl From<ApiError> for Msg {
    fn from(e: ApiError) -> Self {
        match e {
            ApiError::Unauthorized => msg!(gameJournalLoggedOut),
            ApiError::RateLimited {
                retry_after: Some(seconds),
            } => msg!(gameJournalBusyFor, seconds = seconds.to_string()),
            ApiError::RateLimited { retry_after: None } => msg!(gameJournalBusy),
            ApiError::NotFound => msg!(gameJournalNotFound),
            ApiError::InvalidInput => msg!(gameJournalRefused),
            ApiError::Conflict => msg!(gameJournalConflict),
            ApiError::CursorExpired => msg!(gameJournalStartOver),
            ApiError::PayloadTooLarge => msg!(gameJournalTooLarge),
            ApiError::Internal => msg!(gameJournalServerError),
            ApiError::Unreachable => msg!(cantReachGameJournal),
            ApiError::BadAnswer => msg!(gameJournalBadAnswer),
        }
    }
}

/// `{ "error": { "code", "message" } }` from `/api/v1`; only the code is read.
#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorCode,
}

#[derive(Deserialize)]
struct ErrorCode {
    code: String,
}

/// Seconds to wait from `Retry-After`, or `X-Retry-After` (Better Auth's own limiter).
fn retry_after(headers: &HeaderMap) -> Option<u64> {
    ["retry-after", "x-retry-after"]
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok()?.trim().parse().ok())
}

/// Maps an error answer: only an HTTP 401 is `Unauthorized`; otherwise by its `error.code`, else by its status.
pub fn api_error(status: StatusCode, body: &[u8], retry_after: Option<u64>) -> ApiError {
    if status == StatusCode::UNAUTHORIZED {
        return ApiError::Unauthorized;
    }
    let code = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .map(|b| b.error.code);
    match code.as_deref() {
        Some("rate_limited") => ApiError::RateLimited { retry_after },
        Some("not_found") => ApiError::NotFound,
        Some("invalid_input" | "method_not_allowed") => ApiError::InvalidInput,
        Some("conflict") => ApiError::Conflict,
        Some("cursor_expired") => ApiError::CursorExpired,
        Some("payload_too_large") => ApiError::PayloadTooLarge,
        Some("internal") => ApiError::Internal,
        _ => match status.as_u16() {
            429 => ApiError::RateLimited { retry_after },
            404 => ApiError::NotFound,
            400 | 405 | 422 => ApiError::InvalidInput,
            409 => ApiError::Conflict,
            410 => ApiError::CursorExpired,
            413 => ApiError::PayloadTooLarge,
            500..=599 => ApiError::Internal,
            _ => ApiError::BadAnswer,
        },
    }
}

/// The server address as stored: an origin with no path. `https://` only, except `http://localhost` (any port) in
/// debug builds, for a local Game Journal.
pub fn server_origin(input: &str) -> Result<String, Msg> {
    origin_for(input, cfg!(debug_assertions))
}

fn origin_for(input: &str, local_http: bool) -> Result<String, Msg> {
    let bad = || msg!(gameJournalBadServer);
    let url = Url::parse(input.trim()).map_err(|_| bad())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    let scheme_ok = match url.scheme() {
        "https" => true,
        "http" => local_http && local,
        _ => false,
    };
    if !scheme_ok
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    Ok(url.origin().ascii_serialization())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
}

/// `/device/code`'s answer. `Debug` hides the device code, which redeems the log-in.
#[derive(Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPage {
    pub statuses: Vec<StatusRow>,
    pub cursor: String,
    pub has_more: bool,
}

/// A game's current status and score on Game Journal, with its copy keys as the owner sees them. A game with a score
/// but no status has no `status` and `at`; `rating` is none when cleared, and `rated_at` none when never scored.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusRow {
    pub game_id: String,
    pub status: Option<String>,
    pub at: Option<String>,
    pub copy_keys: Vec<String>,
    #[serde(default)]
    pub rating: Option<f64>,
    #[serde(default)]
    pub rated_at: Option<String>,
}

/// One item's answer from `POST /api/v1/statuses`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum ItemResult {
    Failed { error: ItemError },
    Done(Taken),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Taken {
    pub game_id: String,
    /// The game's status on Game Journal after this item: the one sent, or one that won over it; none after a score
    /// for a game without a status.
    pub status: Option<String>,
    pub at: Option<String>,
    pub copy_keys: Vec<String>,
    #[serde(default)]
    pub separate: Vec<Separate>,
    /// Only for an item that sent a score: the game's score afterwards (none: cleared), and when it was set.
    #[serde(default)]
    pub rating: Option<f64>,
    #[serde(default)]
    pub rated_at: Option<String>,
}

/// A card key left on its own game, which holds the owner's writing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Separate {
    pub key: String,
    pub game_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemError {
    pub code: String,
    pub retry_after: Option<u64>,
}

/// A journal entry or review from `/api/v1`, or its tombstone. One shape for both; the fields of the other kind are
/// absent. Unknown fields (`position`) are ignored.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub game_id: String,
    pub copy_keys: Vec<String>,
    pub title: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_minutes: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mood: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoiler_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains_spoilers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    pub visibility: String,
    pub edited_at: String,
    pub revision: i64,
    pub deleted_at: Option<String>,
}

/// A page of the journal or reviews feed.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordPage {
    #[serde(alias = "entries", alias = "reviews")]
    pub records: Vec<Record>,
    pub cursor: String,
    pub has_more: bool,
}

/// Why a journal or review write didn't land.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// `409`: the stored record (or its tombstone) moved on; `None` when the answer didn't carry it.
    Conflict(Option<Box<Record>>),
    /// `429` with reason `new_games_per_day`: the account's new-game budget is spent until `Retry-After`.
    NewGames(Option<u64>),
    Api(ApiError),
}

impl From<ApiError> for Refusal {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

/// A game's art chosen on Game Journal, for its copy keys; `None` keeps the store's art for that slot.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtworkItem {
    pub copy_keys: Vec<String>,
    pub cover_url: Option<String>,
    pub backdrop_url: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Artwork {
    /// `304`: the set sent with this ETag still holds.
    Unchanged,
    Changed {
        etag: Option<String>,
        items: Vec<ArtworkItem>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    Approved(Token),
    Pending,
    /// The code is unknown or already redeemed (`invalid_grant`).
    InvalidGrant,
    /// The log-in was stopped while this request was out.
    Stopped,
    SlowDown,
    Denied,
    Expired,
    Failed(ApiError),
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    server: Url,
    token: Option<Token>,
}

impl Client {
    /// `server` is an origin this build accepts (`server_origin`); the token is only ever sent there.
    pub fn new(server: &str, token: Option<Token>) -> Result<Self, Msg> {
        if server_origin(server)? != server {
            return Err(msg!(gameJournalBadServer));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("Guild/", env!("CARGO_PKG_VERSION")))
            // A redirect could carry the bearer header somewhere else.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(Msg::system)?;
        let server = Url::parse(server).map_err(|_| msg!(gameJournalBadServer))?;
        Ok(Self {
            http,
            server,
            token,
        })
    }

    pub fn with_token(&self, token: Token) -> Self {
        Self {
            token: Some(token),
            ..self.clone()
        }
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.server.clone();
        url.set_path(path);
        url
    }

    /// `<server>/device?user_code=…`, the approval page Guild opens and shows.
    pub fn device_page(&self, user_code: &str) -> String {
        let mut url = self.url("/device");
        url.query_pairs_mut().append_pair("user_code", user_code);
        url.into()
    }

    /// The approval page as the owner reads it: `journal.biem.cloud/device`.
    pub fn device_page_label(&self) -> String {
        let host = self.server.host_str().unwrap_or_default();
        match self.server.port() {
            Some(port) => format!("{host}:{port}/device"),
            None => format!("{host}/device"),
        }
    }

    async fn v1(&self, method: Method, path: &str) -> Result<reqwest::Response, ApiError> {
        self.send(self.http.request(method, self.url(path))).await
    }

    async fn send(
        &self,
        mut request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ApiError> {
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.expose());
        }
        let response = request.send().await.map_err(|_| ApiError::Unreachable)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status.is_redirection() {
            return Err(ApiError::BadAnswer);
        }
        let wait = retry_after(response.headers());
        let body = response.bytes().await.unwrap_or_default();
        Err(api_error(status, &body, wait))
    }

    pub async fn me(&self) -> Result<Me, ApiError> {
        self.v1(Method::GET, "/api/v1/me")
            .await?
            .json()
            .await
            .map_err(|_| ApiError::BadAnswer)
    }

    pub async fn sign_out(&self) -> Result<(), ApiError> {
        self.v1(Method::DELETE, "/api/v1/session").await.map(drop)
    }

    /// `POST /api/v1/statuses`: one result per item, in order.
    pub async fn push_statuses<T: serde::Serialize>(
        &self,
        items: &[T],
    ) -> Result<Vec<ItemResult>, ApiError> {
        #[derive(Deserialize)]
        struct Answer {
            results: Vec<ItemResult>,
        }
        let request = self
            .http
            .post(self.url("/api/v1/statuses"))
            .json(&serde_json::json!({ "items": items }));
        let answer: Answer = self
            .send(request)
            .await?
            .json()
            .await
            .map_err(|_| ApiError::BadAnswer)?;
        if answer.results.len() != items.len() {
            return Err(ApiError::BadAnswer);
        }
        Ok(answer.results)
    }

    /// One page of `GET /api/v1/statuses` with scores, from `since` (a cursor) or from the start.
    pub async fn statuses(&self, since: Option<&str>) -> Result<StatusPage, ApiError> {
        let mut url = self.url("/api/v1/statuses");
        url.query_pairs_mut().append_pair("include", "rating");
        if let Some(since) = since {
            url.query_pairs_mut().append_pair("since", since);
        }
        self.send(self.http.get(url))
            .await?
            .json()
            .await
            .map_err(|_| ApiError::BadAnswer)
    }

    /// One page of the journal (`/api/v1/journal`) or reviews feed, from `since` (a cursor) or a full pull.
    pub async fn records(&self, path: &str, since: Option<&str>) -> Result<RecordPage, ApiError> {
        let mut url = self.url(path);
        if let Some(since) = since {
            url.query_pairs_mut().append_pair("since", since);
        }
        self.send(self.http.get(url))
            .await?
            .json()
            .await
            .map_err(|_| ApiError::BadAnswer)
    }

    /// A journal or review `PUT` or `DELETE` (`path` with its query), the body sent as it is; answers the record.
    pub async fn write(
        &self,
        method: Method,
        path: &str,
        body: Option<&str>,
    ) -> Result<Record, Refusal> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(alias = "entry", alias = "review")]
            record: Record,
        }
        #[derive(Deserialize)]
        struct Refused {
            error: Option<Reason>,
            current: Option<Box<Record>>,
        }
        #[derive(Deserialize)]
        struct Reason {
            reason: Option<String>,
        }
        let url = self
            .server
            .join(path)
            .map_err(|_| Refusal::Api(ApiError::BadAnswer))?;
        let mut request = self.http.request(method, url);
        if let Some(body) = body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.expose());
        }
        let response = request.send().await.map_err(|_| ApiError::Unreachable)?;
        let status = response.status();
        if status.is_success() {
            let answer: Answer = response.json().await.map_err(|_| ApiError::BadAnswer)?;
            return Ok(answer.record);
        }
        if status.is_redirection() {
            return Err(ApiError::BadAnswer.into());
        }
        let wait = retry_after(response.headers());
        let bytes = response.bytes().await.unwrap_or_default();
        let error = api_error(status, &bytes, wait);
        let refused = serde_json::from_slice::<Refused>(&bytes).ok();
        Err(match error {
            ApiError::Conflict => Refusal::Conflict(refused.and_then(|r| r.current)),
            ApiError::RateLimited { retry_after }
                if refused
                    .and_then(|r| r.error?.reason)
                    .is_some_and(|r| r == "new_games_per_day") =>
            {
                Refusal::NewGames(retry_after)
            }
            e => Refusal::Api(e),
        })
    }

    /// `GET /api/v1/artwork`, conditional on `etag`. A server without the route answers an empty set.
    pub async fn artwork(&self, etag: Option<&str>) -> Result<Artwork, ApiError> {
        #[derive(Deserialize)]
        struct Answer {
            items: Vec<ArtworkItem>,
        }
        let mut request = self.http.get(self.url("/api/v1/artwork"));
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token.expose());
        }
        let response = request.send().await.map_err(|_| ApiError::Unreachable)?;
        let status = response.status();
        if status == StatusCode::NOT_MODIFIED {
            return Ok(Artwork::Unchanged);
        }
        if status.is_redirection() {
            return Err(ApiError::BadAnswer);
        }
        if !status.is_success() {
            let wait = retry_after(response.headers());
            let body = response.bytes().await.unwrap_or_default();
            return match api_error(status, &body, wait) {
                ApiError::NotFound => Ok(Artwork::Changed {
                    etag: None,
                    items: Vec::new(),
                }),
                e => Err(e),
            };
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let answer: Answer = response.json().await.map_err(|_| ApiError::BadAnswer)?;
        Ok(Artwork::Changed {
            etag,
            items: answer.items,
        })
    }

    /// An art URL from Game Journal as Guild may fetch it: https, or on this server itself.
    pub fn art_url(&self, url: &str) -> Option<String> {
        let url = self.server.join(url).ok()?;
        let allowed = url.scheme() == "https" || url.origin() == self.server.origin();
        (allowed && url.username().is_empty() && url.password().is_none()).then(|| url.into())
    }

    /// Where to fetch an avatar: this server, or a known avatar host over https, never with credentials in it.
    /// A Discord avatar is asked for as its still PNG, also for an animated one.
    fn avatar_url(&self, url: &str) -> Option<Url> {
        let mut url = self.server.join(url).ok()?;
        if url.host_str() == Some("cdn.discordapp.com") {
            let still = match url.path().rsplit_once('.') {
                Some((stem, _)) => format!("{stem}.png"),
                None => format!("{}.png", url.path()),
            };
            url.set_path(&still);
            url.set_query(Some("size=128"));
        }
        let allowed = url.origin() == self.server.origin()
            || (url.scheme() == "https"
                && url.port().is_none()
                && AVATAR_HOSTS.contains(&url.host_str()?));
        (allowed && url.username().is_empty() && url.password().is_none()).then_some(url)
    }

    /// The avatar's bytes, fetched without the token: a PNG or JPEG of at most 5 MB (`avatar_url`).
    pub async fn avatar(&self, url: &str) -> Option<Vec<u8>> {
        let url = self.avatar_url(url)?;
        let mut response = self.http.get(url).send().await.ok()?;
        let image = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("image/png") || v.starts_with("image/jpeg"));
        if !response.status().is_success() || !image {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > AVATAR_MAX_BYTES {
                return None;
            }
        }
        Some(bytes)
    }

    pub async fn device_code(&self) -> Result<DeviceCode, ApiError> {
        let response = self
            .http
            .post(self.url("/api/auth/device/code"))
            .json(&serde_json::json!({ "client_id": CLIENT_ID }))
            .send()
            .await
            .map_err(|_| ApiError::Unreachable)?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status.as_u16() {
                429 => ApiError::RateLimited {
                    retry_after: retry_after(response.headers()),
                },
                500..=599 => ApiError::Internal,
                // A 400 here is Guild's request or client id: nothing the owner can fix.
                _ => ApiError::BadAnswer,
            });
        }
        response.json().await.map_err(|_| ApiError::BadAnswer)
    }

    pub async fn device_token(&self, device_code: &str) -> Poll {
        let sent = self
            .http
            .post(self.url("/api/auth/device/token"))
            .json(&serde_json::json!({
                "grant_type": DEVICE_GRANT,
                "device_code": device_code,
                "client_id": CLIENT_ID,
            }))
            .send()
            .await;
        let Ok(response) = sent else {
            return Poll::Failed(ApiError::Unreachable);
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Poll::Failed(ApiError::RateLimited {
                retry_after: retry_after(response.headers()),
            });
        }
        let Ok(body) = response.bytes().await else {
            return Poll::Failed(ApiError::Unreachable);
        };
        token_answer(status, &body)
    }
}

/// Reads `/device/token`'s answer: `{ access_token }`, or RFC 8628's `{ error }`.
pub fn token_answer(status: StatusCode, body: &[u8]) -> Poll {
    #[derive(Deserialize)]
    struct Answer {
        access_token: Option<String>,
        error: Option<String>,
    }
    if status.is_server_error() {
        return Poll::Failed(ApiError::Internal);
    }
    let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
        return Poll::Failed(ApiError::BadAnswer);
    };
    if status.is_success() {
        return match answer.access_token.filter(|t| !t.is_empty()) {
            Some(token) => Poll::Approved(Token::new(token)),
            None => Poll::Failed(ApiError::BadAnswer),
        };
    }
    match answer.error.as_deref() {
        Some("authorization_pending") => Poll::Pending,
        Some("slow_down") => Poll::SlowDown,
        Some("access_denied") => Poll::Denied,
        Some("expired_token") => Poll::Expired,
        Some("invalid_grant") => Poll::InvalidGrant,
        // `invalid_client`, `invalid_request`: Guild's own mistake.
        _ => Poll::Failed(ApiError::BadAnswer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamejournal::testing::{reply, serve};

    fn status(code: u16) -> StatusCode {
        StatusCode::from_u16(code).unwrap()
    }

    fn body(code: &str) -> String {
        format!(r#"{{"error":{{"code":"{code}","message":"Server words, never shown."}}}}"#)
    }

    #[test]
    fn error_codes_win_over_statuses() {
        let cases = [
            ("not_found", 404, ApiError::NotFound),
            ("invalid_input", 400, ApiError::InvalidInput),
            ("method_not_allowed", 405, ApiError::InvalidInput),
            ("conflict", 409, ApiError::Conflict),
            ("cursor_expired", 410, ApiError::CursorExpired),
            ("payload_too_large", 413, ApiError::PayloadTooLarge),
            ("internal", 500, ApiError::Internal),
        ];
        for (code, http, want) in cases {
            assert_eq!(
                api_error(status(http), body(code).as_bytes(), None),
                want,
                "{code}"
            );
            // The code decides even under an unexpected status.
            assert_eq!(
                api_error(status(418), body(code).as_bytes(), None),
                want,
                "{code}"
            );
        }
        assert_eq!(
            api_error(status(429), body("rate_limited").as_bytes(), Some(42)),
            ApiError::RateLimited {
                retry_after: Some(42)
            }
        );
    }

    #[test]
    fn only_an_http_401_is_unauthorized() {
        assert_eq!(
            api_error(status(403), body("unauthorized").as_bytes(), None),
            ApiError::BadAnswer
        );
        assert_eq!(
            api_error(status(401), body("conflict").as_bytes(), None),
            ApiError::Unauthorized
        );
        assert_eq!(
            api_error(status(401), b"<html>proxy</html>", None),
            ApiError::Unauthorized
        );
    }

    #[test]
    fn statuses_decide_without_a_code() {
        let cases = [
            (404, ApiError::NotFound),
            (409, ApiError::Conflict),
            (410, ApiError::CursorExpired),
            (413, ApiError::PayloadTooLarge),
            (502, ApiError::Internal),
            (418, ApiError::BadAnswer),
            (429, ApiError::RateLimited { retry_after: None }),
        ];
        for (http, want) in cases {
            assert_eq!(api_error(status(http), b"<html>proxy</html>", None), want);
        }
    }

    #[test]
    fn errors_become_message_codes_without_server_text() {
        let msg = Msg::from(api_error(status(409), body("conflict").as_bytes(), None));
        assert_eq!(msg, msg!(gameJournalConflict));
        assert!(msg.params.is_empty());
        assert_eq!(
            Msg::from(ApiError::Unauthorized),
            msg!(gameJournalLoggedOut)
        );
        assert_eq!(Msg::from(ApiError::Unreachable), msg!(cantReachGameJournal));
        assert_eq!(
            Msg::from(ApiError::RateLimited {
                retry_after: Some(30)
            }),
            msg!(gameJournalBusyFor, seconds = "30")
        );
    }

    #[test]
    fn token_answers() {
        let err = |e: &str| format!(r#"{{"error":"{e}","error_description":"x"}}"#).into_bytes();
        assert_eq!(
            token_answer(status(400), &err("authorization_pending")),
            Poll::Pending
        );
        assert_eq!(token_answer(status(400), &err("slow_down")), Poll::SlowDown);
        assert_eq!(
            token_answer(status(400), &err("access_denied")),
            Poll::Denied
        );
        assert_eq!(
            token_answer(status(400), &err("expired_token")),
            Poll::Expired
        );
        assert_eq!(
            token_answer(status(400), &err("invalid_grant")),
            Poll::InvalidGrant
        );
        assert_eq!(
            token_answer(status(400), &err("invalid_client")),
            Poll::Failed(ApiError::BadAnswer)
        );
        assert_eq!(
            token_answer(status(502), b"Bad gateway"),
            Poll::Failed(ApiError::Internal)
        );
        assert_eq!(
            token_answer(status(500), &err("server_error")),
            Poll::Failed(ApiError::Internal)
        );
        assert_eq!(
            token_answer(
                status(200),
                br#"{"access_token":"abc","token_type":"Bearer","expires_in":2592000,"scope":""}"#
            ),
            Poll::Approved(Token::new("abc".into()))
        );
        assert_eq!(
            token_answer(status(200), br#"{"access_token":""}"#),
            Poll::Failed(ApiError::BadAnswer)
        );
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let token = Token::new("secret-session-token".into());
        assert!(!format!("{token:?}").contains("secret"));
        assert!(!format!("{:?}", Poll::Approved(token)).contains("secret"));
        let code = DeviceCode {
            device_code: "secret-device-code".into(),
            user_code: "ABCDEFGH".into(),
            expires_in: 600,
            interval: 5,
        };
        let shown = format!("{code:?}");
        assert!(!shown.contains("secret") && shown.contains("ABCDEFGH"));
    }

    #[test]
    fn server_addresses() {
        assert_eq!(
            server_origin(" https://journal.biem.cloud/ ").unwrap(),
            DEFAULT_SERVER
        );
        assert_eq!(
            server_origin("https://Journal.Example.org:8443").unwrap(),
            "https://journal.example.org:8443"
        );
        for bad in [
            "",
            "journal.biem.cloud",
            "http://journal.biem.cloud",
            "https://journal.biem.cloud/app",
            "https://journal.biem.cloud/?x=1",
            "https://user:pw@journal.biem.cloud",
            "ftp://journal.biem.cloud",
            "http://localhost.example.org:3100",
        ] {
            assert!(server_origin(bad).is_err(), "{bad}");
        }
        assert_eq!(
            origin_for("http://localhost:3100", true).unwrap(),
            "http://localhost:3100"
        );
        // A release build never talks to an http server, even one a debug build stored.
        assert!(origin_for("http://localhost:3100", false).is_err());
        assert!(origin_for("http://127.0.0.1:3100", false).is_err());
    }

    #[test]
    fn v1_calls_send_the_bearer_token_and_map_errors() {
        let (origin, server) = serve(vec![
            reply(
                "200 OK",
                "",
                r#"{"id":"u1","username":"smoke2","displayName":"Smoke","avatarUrl":null}"#,
            ),
            reply(
                "429 Too Many Requests",
                "Retry-After: 7\r\n",
                &body("rate_limited"),
            ),
            reply(
                "401 Unauthorized",
                "WWW-Authenticate: Bearer\r\n",
                &body("unauthorized"),
            ),
            reply("204 No Content", "", ""),
        ]);
        let client = Client::new(&origin, Some(Token::new("tok-123".into()))).unwrap();
        tauri::async_runtime::block_on(async {
            assert_eq!(client.me().await.unwrap().username, "smoke2");
            assert_eq!(
                client.me().await,
                Err(ApiError::RateLimited {
                    retry_after: Some(7)
                })
            );
            assert_eq!(client.me().await, Err(ApiError::Unauthorized));
            assert_eq!(client.sign_out().await, Ok(()));
        });
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("GET /api/v1/me "));
        assert!(requests[3].starts_with("DELETE /api/v1/session "));
        for request in &requests {
            let lower = request.to_ascii_lowercase();
            assert!(lower.contains("authorization: bearer tok-123"), "{request}");
            assert!(lower.contains("user-agent: guild/"), "{request}");
        }
    }

    #[test]
    fn redirects_are_not_followed() {
        // Only one answer: a followed redirect would hang on the second connection.
        let (origin, server) = serve(vec![reply(
            "302 Found",
            "Location: https://elsewhere.example/api/v1/me\r\n",
            "",
        )]);
        let client = Client::new(&origin, Some(Token::new("tok".into()))).unwrap();
        let answer = tauri::async_runtime::block_on(client.me());
        assert_eq!(answer, Err(ApiError::BadAnswer));
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn device_flow_requests_follow_the_plugin() {
        let (origin, server) = serve(vec![
            reply(
                "200 OK",
                "",
                r#"{"device_code":"dev-1","user_code":"ABCDEFGH","verification_uri":"http://x/device","verification_uri_complete":"http://x/device?user_code=ABCDEFGH","expires_in":600,"interval":5}"#,
            ),
            reply(
                "400 Bad Request",
                "",
                r#"{"error":"authorization_pending","error_description":"Authorization pending"}"#,
            ),
            reply(
                "429 Too Many Requests",
                "X-Retry-After: 12\r\n",
                r#"{"message":"Too many requests. Please try again later."}"#,
            ),
            reply(
                "200 OK",
                "",
                r#"{"access_token":"tok-9","token_type":"Bearer","expires_in":2592000,"scope":""}"#,
            ),
        ]);
        let client = Client::new(&origin, None).unwrap();
        tauri::async_runtime::block_on(async {
            let code = client.device_code().await.unwrap();
            assert_eq!((code.user_code.as_str(), code.interval), ("ABCDEFGH", 5));
            assert_eq!(client.device_token(&code.device_code).await, Poll::Pending);
            // Better Auth's limiter, not the plugin's `slow_down`.
            assert_eq!(
                client.device_token(&code.device_code).await,
                Poll::Failed(ApiError::RateLimited {
                    retry_after: Some(12)
                })
            );
            assert_eq!(
                client.device_token(&code.device_code).await,
                Poll::Approved(Token::new("tok-9".into()))
            );
        });
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("POST /api/auth/device/code "));
        assert!(requests[0].ends_with(r#"{"client_id":"guild"}"#));
        assert!(!requests[0].to_ascii_lowercase().contains("authorization:"));
        let token_body: serde_json::Value =
            serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(
            token_body,
            serde_json::json!({
                "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                "device_code": "dev-1",
                "client_id": "guild",
            })
        );
    }

    #[test]
    fn avatars_come_only_from_known_places() {
        let client = Client::new(DEFAULT_SERVER, None).unwrap();
        tauri::async_runtime::block_on(async {
            for url in [
                "https://evil.example/a.png",
                "http://avatars.steamstatic.com/a.jpg",
                "https://user:pw@cdn.discordapp.com/a.png",
                "https://avatars.steamstatic.com:8443/a.jpg",
            ] {
                assert_eq!(client.avatar(url).await, None, "{url}");
            }
        });
        assert_eq!(
            client
                .avatar_url("https://cdn.discordapp.com/avatars/1/a_abc.gif")
                .unwrap()
                .as_str(),
            "https://cdn.discordapp.com/avatars/1/a_abc.png?size=128"
        );
        assert!(
            client
                .avatar_url("https://avatars.steamstatic.com/x_full.jpg")
                .is_some()
        );
        assert!(Client::new("http://journal.biem.cloud", None).is_err());
        assert!(Client::new("https://journal.biem.cloud/app", None).is_err());
        let png = |len: usize| {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{}",
                "x".repeat(len)
            )
        };
        let (origin, server) = serve(vec![
            png(10),
            reply("200 OK", "", "{}"),
            png(AVATAR_MAX_BYTES + 1),
        ]);
        let client = Client::new(&origin, None).unwrap();
        tauri::async_runtime::block_on(async {
            assert_eq!(
                client.avatar("/avatar.png").await.map(|b| b.len()),
                Some(10)
            );
            // Not an image.
            assert_eq!(client.avatar("/avatar.png").await, None);
            assert_eq!(client.avatar("/avatar.png").await, None);
        });
        server.join().unwrap();
    }

    #[test]
    fn an_unreachable_server_is_its_own_error() {
        let port = crate::gamejournal::testing::closed_port();
        let client = Client::new(&format!("http://127.0.0.1:{port}"), None).unwrap();
        let answer = tauri::async_runtime::block_on(client.me());
        assert_eq!(answer, Err(ApiError::Unreachable));
    }

    #[test]
    #[ignore = "needs a local Game Journal: GAMEJOURNAL_LIVE=http://localhost:3100"]
    fn live_device_flow_waits_for_approval() {
        let server = std::env::var("GAMEJOURNAL_LIVE").unwrap();
        let client = Client::new(&server, None).unwrap();
        let stale = Client::new(&server, Some(Token::new("not-a-session".into()))).unwrap();
        tauri::async_runtime::block_on(async {
            let code = client.device_code().await.unwrap();
            println!(
                "user code {}",
                crate::gamejournal::auth::format_user_code(&code.user_code)
            );
            assert_eq!((code.interval, code.expires_in), (5, 600));
            assert_eq!(client.device_token(&code.device_code).await, Poll::Pending);
            // Sooner than `interval` after the last poll.
            assert_eq!(client.device_token(&code.device_code).await, Poll::SlowDown);
            assert_eq!(
                client.device_token("no-such-code").await,
                Poll::InvalidGrant
            );
            assert_eq!(stale.me().await, Err(ApiError::Unauthorized));
            assert_eq!(stale.sign_out().await, Err(ApiError::Unauthorized));
        });
    }

    #[test]
    fn artwork_is_conditional_and_a_missing_route_means_none() {
        let (origin, server) = serve(vec![
            reply(
                "200 OK",
                "ETag: \"v1\"\r\n",
                r#"{"items":[{"copyKeys":["steam-268050","epic-abc"],"coverUrl":"https://cdn.example/c.jpg","backdropUrl":null}]}"#,
            ),
            "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n".to_string(),
            reply("404 Not Found", "", "<html>Not found</html>"),
            reply("401 Unauthorized", "", &body("unauthorized")),
        ]);
        let client = Client::new(&origin, Some(Token::new("tok".into()))).unwrap();
        tauri::async_runtime::block_on(async {
            assert_eq!(
                client.artwork(None).await,
                Ok(Artwork::Changed {
                    etag: Some("\"v1\"".into()),
                    items: vec![ArtworkItem {
                        copy_keys: vec!["steam-268050".into(), "epic-abc".into()],
                        cover_url: Some("https://cdn.example/c.jpg".into()),
                        backdrop_url: None,
                    }],
                })
            );
            assert_eq!(client.artwork(Some("\"v1\"")).await, Ok(Artwork::Unchanged));
            assert_eq!(
                client.artwork(Some("\"v1\"")).await,
                Ok(Artwork::Changed {
                    etag: None,
                    items: Vec::new()
                })
            );
            assert_eq!(client.artwork(None).await, Err(ApiError::Unauthorized));
        });
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("GET /api/v1/artwork "));
        assert!(!requests[0].to_ascii_lowercase().contains("if-none-match"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("if-none-match: \"v1\"")
        );
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("authorization: bearer tok")
        );
    }

    #[test]
    fn art_urls_are_https_or_the_server() {
        let client = Client::new(DEFAULT_SERVER, None).unwrap();
        assert_eq!(
            client.art_url("https://cdn.example/c.jpg").as_deref(),
            Some("https://cdn.example/c.jpg")
        );
        assert_eq!(
            client.art_url("/uploads/c.jpg").as_deref(),
            Some("https://journal.biem.cloud/uploads/c.jpg")
        );
        for bad in [
            "http://cdn.example/c.jpg",
            "file:///etc/passwd",
            "https://u:p@cdn.example/c.jpg",
        ] {
            assert_eq!(client.art_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn device_page_stays_on_the_server() {
        let client = Client::new(DEFAULT_SERVER, None).unwrap();
        assert_eq!(
            client.device_page("ABCDEFGH"),
            "https://journal.biem.cloud/device?user_code=ABCDEFGH"
        );
        assert_eq!(client.device_page_label(), "journal.biem.cloud/device");
    }
}
