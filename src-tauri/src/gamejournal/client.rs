//! The one HTTP client for Game Journal: `/api/v1` with the bearer token, and the device sign-in under `/api/auth`.
//! Server text never reaches the owner; errors become message codes (`ApiError`).

use std::fmt;
use std::time::Duration;

use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;

use crate::msg::Msg;

pub const DEFAULT_SERVER: &str = "https://journal.biem.cloud";
const CLIENT_ID: &str = "guild";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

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
    /// Seconds from `Retry-After`, when the server sent it.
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
            ApiError::Unauthorized => msg!(gameJournalSignedOut),
            ApiError::RateLimited { .. } => msg!(gameJournalBusy),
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

/// Maps an error answer by its `error.code`, else by its HTTP status.
pub fn api_error(status: StatusCode, body: &[u8], retry_after: Option<&str>) -> ApiError {
    let code = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .map(|b| b.error.code);
    let rate_limited = || ApiError::RateLimited {
        retry_after: retry_after.and_then(|v| v.trim().parse().ok()),
    };
    match code.as_deref() {
        Some("unauthorized") => ApiError::Unauthorized,
        Some("rate_limited") => rate_limited(),
        Some("not_found") => ApiError::NotFound,
        Some("invalid_input" | "method_not_allowed") => ApiError::InvalidInput,
        Some("conflict") => ApiError::Conflict,
        Some("cursor_expired") => ApiError::CursorExpired,
        Some("payload_too_large") => ApiError::PayloadTooLarge,
        Some("internal") => ApiError::Internal,
        _ => match status.as_u16() {
            401 => ApiError::Unauthorized,
            429 => rate_limited(),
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
    let bad = || msg!(gameJournalBadServer);
    let url = Url::parse(input.trim()).map_err(|_| bad())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    let scheme_ok = match url.scheme() {
        "https" => true,
        "http" => cfg!(debug_assertions) && local,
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

/// `/device/code`'s answer. `Debug` hides the device code, which redeems the sign-in.
#[derive(Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri_complete: String,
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

/// One answer from `/device/token`.
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    Approved(Token),
    Pending,
    SlowDown,
    Denied,
    Expired,
    Failed(ApiError),
}

pub struct Client {
    http: reqwest::Client,
    server: Url,
    token: Option<Token>,
}

impl Client {
    /// `server` is a stored origin (`server_origin`).
    pub fn new(server: &str, token: Option<Token>) -> Result<Self, Msg> {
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

    fn url(&self, path: &str) -> Url {
        let mut url = self.server.clone();
        url.set_path(path);
        url
    }

    /// Whether `url` is on this server, so it may be opened in the browser.
    pub fn same_origin(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| u.origin() == self.server.origin())
    }

    /// `<server>/device?user_code=…`, the approval page.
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

    /// A `/api/v1` call with the bearer token; an error answer becomes an `ApiError`.
    async fn v1(&self, method: Method, path: &str) -> Result<reqwest::Response, ApiError> {
        let mut request = self.http.request(method, self.url(path));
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
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.unwrap_or_default();
        Err(api_error(status, &body, retry_after.as_deref()))
    }

    pub async fn me(&self) -> Result<Me, ApiError> {
        self.v1(Method::GET, "/api/v1/me")
            .await?
            .json()
            .await
            .map_err(|_| ApiError::BadAnswer)
    }

    /// Ends this token's session on the server.
    pub async fn sign_out(&self) -> Result<(), ApiError> {
        self.v1(Method::DELETE, "/api/v1/session").await.map(drop)
    }

    /// The avatar's bytes, fetched without the token; `None` for anything but an https URL or this server.
    pub async fn avatar(&self, url: &str) -> Option<Vec<u8>> {
        let url = self.server.join(url).ok()?;
        if url.scheme() != "https" && url.origin() != self.server.origin() {
            return None;
        }
        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        Some(response.bytes().await.ok()?.to_vec())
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
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse().ok());
            return Err(match status.as_u16() {
                429 => ApiError::RateLimited { retry_after },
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
    let Ok(answer) = serde_json::from_slice::<Answer>(body) else {
        return Poll::Failed(if status.is_server_error() {
            ApiError::Internal
        } else {
            ApiError::BadAnswer
        });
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
        _ if status.is_server_error() => Poll::Failed(ApiError::Internal),
        // `invalid_grant` (unknown or used code), `invalid_client`, `invalid_request`.
        _ => Poll::Failed(ApiError::BadAnswer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> StatusCode {
        StatusCode::from_u16(code).unwrap()
    }

    fn body(code: &str) -> Vec<u8> {
        format!(r#"{{"error":{{"code":"{code}","message":"Server words, never shown."}}}}"#)
            .into_bytes()
    }

    #[test]
    fn error_codes_win_over_statuses() {
        let cases = [
            ("unauthorized", 401, ApiError::Unauthorized),
            ("not_found", 404, ApiError::NotFound),
            ("invalid_input", 400, ApiError::InvalidInput),
            ("method_not_allowed", 405, ApiError::InvalidInput),
            ("conflict", 409, ApiError::Conflict),
            ("cursor_expired", 410, ApiError::CursorExpired),
            ("payload_too_large", 413, ApiError::PayloadTooLarge),
            ("internal", 500, ApiError::Internal),
        ];
        for (code, http, want) in cases {
            assert_eq!(api_error(status(http), &body(code), None), want, "{code}");
            // The code decides even under an unexpected status.
            assert_eq!(api_error(status(418), &body(code), None), want, "{code}");
        }
        assert_eq!(
            api_error(status(429), &body("rate_limited"), Some(" 42 ")),
            ApiError::RateLimited {
                retry_after: Some(42)
            }
        );
    }

    #[test]
    fn statuses_decide_without_a_code() {
        let cases = [
            (401, ApiError::Unauthorized),
            (404, ApiError::NotFound),
            (409, ApiError::Conflict),
            (410, ApiError::CursorExpired),
            (413, ApiError::PayloadTooLarge),
            (502, ApiError::Internal),
            (418, ApiError::BadAnswer),
        ];
        for (http, want) in cases {
            assert_eq!(api_error(status(http), b"<html>proxy</html>", None), want);
        }
        assert_eq!(
            api_error(status(429), b"", Some("soon")),
            ApiError::RateLimited { retry_after: None }
        );
    }

    #[test]
    fn errors_become_message_codes_without_server_text() {
        let msg = Msg::from(api_error(status(409), &body("conflict"), None));
        assert_eq!(msg, msg!(gameJournalConflict));
        assert!(msg.params.is_empty());
        assert_eq!(
            Msg::from(ApiError::Unauthorized),
            msg!(gameJournalSignedOut)
        );
        assert_eq!(Msg::from(ApiError::Unreachable), msg!(cantReachGameJournal));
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
            Poll::Failed(ApiError::BadAnswer)
        );
        assert_eq!(
            token_answer(status(502), b"Bad gateway"),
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
            verification_uri_complete: "https://journal.biem.cloud/device?user_code=ABCDEFGH"
                .into(),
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
        ] {
            assert!(server_origin(bad).is_err(), "{bad}");
        }
        // Only debug builds talk to a local server over http.
        assert_eq!(
            server_origin("http://localhost:3100").is_ok(),
            cfg!(debug_assertions)
        );
    }

    /// A local server answering each connection with the next canned response; returns its origin and, once done,
    /// the requests it read (head and body).
    fn serve(responses: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 4096];
                // Head, then as many body bytes as Content-Length says.
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                seen.push(String::from_utf8_lossy(&request).to_string());
                stream.write_all(response.as_bytes()).unwrap();
            }
            seen
        });
        (origin, handle)
    }

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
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
                &String::from_utf8(body("rate_limited")).unwrap(),
            ),
            reply(
                "401 Unauthorized",
                "WWW-Authenticate: Bearer\r\n",
                &String::from_utf8(body("unauthorized")).unwrap(),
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
    fn an_unreachable_server_is_its_own_error() {
        // Bound then dropped, so nothing listens there.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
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
            assert!(code.verification_uri_complete.contains(&code.user_code));
            assert_eq!(client.device_token(&code.device_code).await, Poll::Pending);
            // Sooner than `interval` after the last poll.
            assert_eq!(client.device_token(&code.device_code).await, Poll::SlowDown);
            assert_eq!(
                client.device_token("no-such-code").await,
                Poll::Failed(ApiError::BadAnswer)
            );
            assert_eq!(stale.me().await, Err(ApiError::Unauthorized));
            assert_eq!(stale.sign_out().await, Err(ApiError::Unauthorized));
        });
    }

    #[test]
    fn device_page_stays_on_the_server() {
        let client = Client::new(DEFAULT_SERVER, None).unwrap();
        assert_eq!(
            client.device_page("ABCDEFGH"),
            "https://journal.biem.cloud/device?user_code=ABCDEFGH"
        );
        assert_eq!(client.device_page_label(), "journal.biem.cloud/device");
        assert!(client.same_origin("https://journal.biem.cloud/device?user_code=X"));
        assert!(!client.same_origin("https://evil.example/device"));
        assert!(!client.same_origin("http://journal.biem.cloud/device"));
    }
}
