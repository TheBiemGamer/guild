//! Signing in to Game Journal from Settings. The token goes from the server's answer into the keyring and never
//! reaches the UI or the log.

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::{AppState, Res, allow, blocking};
use crate::cache;
use crate::gamejournal::client::{ApiError, Client, DEFAULT_SERVER};
use crate::gamejournal::{self, auth};
use crate::msg::Msg;
use crate::settings;

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GameJournalView {
    /// The server address; `DEFAULT_SERVER` unless the owner set another.
    pub(super) server: String,
    pub(super) default_server: &'static str,
    pub(super) signed_in: bool,
    /// From the last `GET /api/v1/me`; `None` until one answered.
    pub(super) account: Option<Account>,
    /// Game Journal ended the session (a 401): the Settings dot and "Signed out of Game Journal".
    pub(super) attention: bool,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub(super) username: String,
    pub(super) display_name: String,
    /// The avatar file, for the asset protocol.
    pub(super) avatar: Option<String>,
}

/// What the owner types at the server's `/device` page.
#[derive(Serialize, Clone, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SignInCode {
    /// `ABCD-EFGH`.
    user_code: String,
    /// The page as the owner reads it, like `journal.biem.cloud/device`.
    page: String,
}

fn avatar_file(app: &AppHandle) -> std::path::PathBuf {
    app.state::<AppState>()
        .dirs
        .art
        .join("gamejournal-avatar.jpg")
}

fn server(app: &AppHandle) -> Res<String> {
    let conn = cache::db::open(&app.state::<AppState>().dirs.db)?;
    Ok(settings::gamejournal_server(&conn))
}

pub(super) fn view(app: &AppHandle) -> Res<GameJournalView> {
    let state = app.state::<AppState>();
    let conn = cache::db::open(&state.dirs.db)?;
    let signed_in = settings::gamejournal_token().is_some();
    let avatar = avatar_file(app);
    let account = gamejournal::profile(&conn)
        .filter(|_| signed_in)
        .map(|me| Account {
            avatar: (me.avatar_url.is_some() && avatar.exists())
                .then(|| allow(app, avatar.clone()))
                .flatten(),
            username: me.username,
            display_name: me.display_name,
        });
    Ok(GameJournalView {
        server: settings::gamejournal_server(&conn),
        default_server: DEFAULT_SERVER,
        signed_in,
        account,
        attention: state.lock().game_journal_attention,
    })
}

/// Opens a page of the server: https, or a local http server in a debug build (`client::server_origin`).
fn open(url: &str) -> Res<()> {
    if cfg!(debug_assertions) && url.starts_with("http://") {
        return crate::platform::shell_open(url).map_err(Msg::from);
    }
    crate::platform::open_url(url).map_err(Msg::from)
}

/// Game Journal refused the token: forget it and raise the Settings dot.
async fn session_lost(app: &AppHandle) {
    tracing::info!("Game Journal ended the session; signed out");
    let app = app.clone();
    blocking(move || {
        let state = app.state::<AppState>();
        let forgot = cache::db::open(&state.dirs.db)
            .map_err(Msg::from)
            .and_then(|conn| gamejournal::forget(&conn, &avatar_file(&app)));
        if let Err(e) = forgot {
            tracing::warn!("forgetting the Game Journal sign-in: {e}");
        }
        state.lock().game_journal_attention = true;
    })
    .await;
}

/// Reads the profile from `GET /api/v1/me` and stores it, with its avatar. Fails quietly but for a 401.
async fn refresh_profile(app: &AppHandle, client: &Client) {
    let me = match client.me().await {
        Ok(me) => me,
        Err(ApiError::Unauthorized) => return session_lost(app).await,
        Err(e) => return tracing::warn!("Game Journal profile: {e:?}"),
    };
    let dest = avatar_file(app);
    let old = {
        let app = app.clone();
        blocking(move || {
            let conn = cache::db::open(&app.state::<AppState>().dirs.db).ok()?;
            gamejournal::profile(&conn)?.avatar_url
        })
        .await
    };
    let bytes = match &me.avatar_url {
        Some(url) if old.as_ref() != Some(url) || !dest.exists() => client.avatar(url).await,
        _ => None,
    };
    let app = app.clone();
    blocking(move || {
        if let Some(bytes) = bytes
            && !gamejournal::save_avatar(&bytes, &dest)
        {
            _ = fs_err::remove_file(&dest);
        }
        let conn = cache::db::open(&app.state::<AppState>().dirs.db)?;
        gamejournal::set_profile(&conn, Some(&me))
    })
    .await
    .unwrap_or_else(|e| tracing::warn!("saving the Game Journal profile: {e}"));
}

/// Settings' Game Journal row, refreshed from the server when signed in.
#[tauri::command]
#[specta::specta]
pub async fn game_journal(app: AppHandle) -> Res<GameJournalView> {
    if let Some(token) = settings::gamejournal_token() {
        let client = Client::new(&blocking_server(&app).await?, Some(token))?;
        refresh_profile(&app, &client).await;
    }
    blocking(move || view(&app)).await
}

async fn blocking_server(app: &AppHandle) -> Res<String> {
    let app = app.clone();
    blocking(move || server(&app)).await
}

/// Signs in with the device flow: sends the code to show through `on_code`, opens the approval page, and polls until
/// the owner approves or denies it, the code expires, or `game_journal_sign_in_cancel`. A new sign-in stops the last.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_sign_in(
    app: AppHandle,
    on_code: Channel<SignInCode>,
) -> Res<GameJournalView> {
    let state = app.state::<AppState>();
    let sign_ins = &state.game_journal;
    let mine = sign_ins.start();
    let server = blocking_server(&app).await?;
    let client = Client::new(&server, None)?;
    let code = client.device_code().await.map_err(Msg::from)?;
    if !sign_ins.current(mine) {
        return Err(msg!(gameJournalSignInStopped));
    }
    let page = client.device_page(&code.user_code);
    on_code
        .send(SignInCode {
            user_code: auth::format_user_code(&code.user_code),
            page: client.device_page_label(),
        })
        .map_err(Msg::system)?;
    let complete = if client.same_origin(&code.verification_uri_complete) {
        &code.verification_uri_complete
    } else {
        &page
    };
    if let Err(e) = open(complete) {
        tracing::warn!("opening the Game Journal sign-in page: {e}");
    }
    let (client_ref, device) = (&client, code.device_code.as_str());
    let token = auth::poll_until_done(
        code.interval,
        code.expires_in,
        || client_ref.device_token(device),
        |pause| sign_ins.wait(mine, pause),
    )
    .await?;
    let signed = Client::new(&server, Some(token.clone()))?;
    if !sign_ins.current(mine) {
        // Approved after the owner stopped waiting: end that session again.
        _ = signed.sign_out().await;
        return Err(msg!(gameJournalSignInStopped));
    }
    blocking(move || settings::set_gamejournal_token(Some(&token))).await?;
    state.lock().game_journal_attention = false;
    refresh_profile(&app, &signed).await;
    blocking(move || view(&app)).await
}

/// Stops the running sign-in, if any.
#[tauri::command]
#[specta::specta]
pub fn game_journal_sign_in_cancel(app: AppHandle) {
    app.state::<AppState>().game_journal.stop();
}

/// Opens the server's approval page for `user_code` again.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_open_page(app: AppHandle, user_code: String) -> Res<()> {
    let client = Client::new(&blocking_server(&app).await?, None)?;
    open(&client.device_page(&user_code.replace('-', "")))
}

/// Ends the session on the server (best effort), then forgets it here.
#[tauri::command]
#[specta::specta]
pub async fn game_journal_sign_out(app: AppHandle) -> Res<()> {
    if let Some(token) = settings::gamejournal_token() {
        let client = Client::new(&blocking_server(&app).await?, Some(token))?;
        if let Err(e) = client.sign_out().await {
            tracing::warn!("Game Journal sign out: {e:?}");
        }
    }
    blocking(move || {
        let state = app.state::<AppState>();
        let conn = cache::db::open(&state.dirs.db)?;
        gamejournal::forget(&conn, &avatar_file(&app))?;
        state.lock().game_journal_attention = false;
        Ok(())
    })
    .await
}
