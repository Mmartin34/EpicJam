//! Web control panel (HTTPS + JSON API), with login and user administration.
//!
//! Runs on the tokio runtime, fully decoupled from the audio thread: handlers read
//! the latest snapshot or enqueue a [`ControlCommand`]. Slow work (password hashing,
//! sequence decoding, file I/O) runs in blocking tasks, never on the engine.
//!
//! Public: `GET /login`, `POST /api/login`, `GET /healthz`, `GET /assets/style.css`.
//! Everything else requires a session cookie; `/admin` and `/api/users*` require the
//! admin role. Unauthenticated API calls get 401, pages redirect to `/login`.
//!
//! | Method | Path                              | Body / result                    |
//! |--------|-----------------------------------|----------------------------------|
//! | GET    | `/`, `/admin`                     | mixer page, user admin page      |
//! | GET    | `/api/me`                         | -> `UserInfo`                    |
//! | POST   | `/api/logout`                     |                                  |
//! | PUT    | `/api/me/password`                | `{ current, new }`               |
//! | GET    | `/api/state`                      | -> `ServerSnapshot`              |
//! | PUT    | `/api/metronome`                  | `MetronomeSettings`              |
//! | PUT    | `/api/master`                     | `{ gain }`                       |
//! | PUT    | `/api/clients/{id}`               | `ClientUpdate` (partial)         |
//! | DELETE | `/api/clients/{id}`               | kick                             |
//! | GET    | `/api/downloads`                  | -> `DownloadsInfo`               |
//! | GET    | `/download/{file}`                | client binary                    |
//! | GET    | `/api/sequences`                  | -> library + ffmpeg availability |
//! | PUT    | `/api/sequences/{name}`           | raw file upload                  |
//! | DELETE | `/api/sequences/{name}`           |                                  |
//! | POST   | `/api/sequences/{name}/load`      | decode + load into the engine    |
//! | POST   | `/api/sequence/unload`            |                                  |
//! | POST   | `/api/sequence/transport`         | `{ play?, seek_s? }`             |
//! | PUT    | `/api/sequence/mix`               | `SequenceMixUpdate`              |
//! | POST   | `/api/record/start`, `/stop`      |                                  |
//! | PUT    | `/api/record/sources`             | `RecordSourcesUpdate`            |
//! | PUT    | `/api/record/settings`            | `{ format: mp3|flac, stereo }`   |
//! | GET    | `/api/recordings`                 | -> list + settings               |
//! | GET    | `/recordings/{file}`              | MP3 / FLAC download              |
//! | DELETE | `/api/recordings/{file}`          |                                  |
//! | GET    | `/api/users`                      | admin: list                      |
//! | POST   | `/api/users`                      | admin: `{ username, password, admin }` |
//! | PUT    | `/api/users/{name}`               | admin: `{ password?, admin? }`   |
//! | DELETE | `/api/users/{name}`               | admin                            |

use crate::control::{
    ClientUpdate, ControlCommand, ControlHandle, RecordSourcesUpdate, SequenceMixUpdate,
    SequenceTransport, ServerSnapshot,
};
use crate::downloads::{ClientBinary, ClientDir};
use crate::recorder::{self, ActiveRecording, RecordSettings};
use crate::sequence::{self, ChannelMap, Library};
use crate::users::{UserInfo, UserStore, WebSessions};
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, FromRef, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{any, delete, get, post, put};
use axum::{Extension, Json, Router};
use nmp_core::metronome::MetronomeSettings;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

const INDEX_HTML: &str = include_str!("../web/index.html");
const LOGIN_HTML: &str = include_str!("../web/login.html");
const ADMIN_HTML: &str = include_str!("../web/admin.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
const COOKIE: &str = "epicjam_session";
/// Largest accepted sequence upload.
const MAX_UPLOAD: usize = 512 * 1024 * 1024;
/// Period of the state push to browsers (the engine's default snapshot period).
const STATE_PUSH_INTERVAL: Duration = Duration::from_millis(100);
/// How often an open state socket re-checks its web session (logout, deleted user).
const WS_SESSION_CHECK: Duration = Duration::from_secs(5);
/// WebSocket close code telling the page to go back to the login screen.
const WS_CLOSE_UNAUTHORIZED: u16 = 4401;

/// What musicians need to join: client downloads and the audio address.
#[derive(Debug)]
pub struct JoinInfo {
    pub clients: ClientDir,
    /// UDP port the engine listens on.
    pub audio_port: u16,
    /// Explicit public audio address (`NMP_PUBLIC_AUDIO_ADDR`), if configured.
    pub public_audio_addr: Option<String>,
}

/// Sequences and recordings (both need ffmpeg).
#[derive(Debug)]
pub struct Media {
    /// `None` when ffmpeg is not available: the features are then disabled.
    pub ffmpeg: Option<PathBuf>,
    pub library: Library,
    pub recordings_dir: PathBuf,
    pub channel_map: ChannelMap,
}

/// Everything the HTTP layer needs.
pub struct WebContext {
    pub control: ControlHandle,
    pub join: JoinInfo,
    pub users: UserStore,
    pub media: Media,
    /// Mark cookies `Secure` (true when serving HTTPS).
    pub secure_cookies: bool,
}

#[derive(Clone)]
struct AppState {
    control: ControlHandle,
    join: Arc<JoinInfo>,
    users: Arc<Mutex<UserStore>>,
    sessions: Arc<Mutex<WebSessions>>,
    media: Arc<Media>,
    recording: Arc<Mutex<Option<ActiveRecording>>>,
    record_settings: Arc<Mutex<RecordSettings>>,
    state_push: Arc<StatePush>,
    secure_cookies: bool,
}

/// Fan-out of the engine state to every open panel.
///
/// One task serializes the snapshot once per period, whatever the number of
/// browsers; `watch` keeps only the latest value, so a slow browser skips states
/// instead of queueing them (no backlog, no growing memory).
struct StatePush {
    tx: Arc<watch::Sender<Utf8Bytes>>,
    /// The pump task is started by the first WebSocket (it needs the tokio runtime).
    started: Once,
}

impl FromRef<AppState> for ControlHandle {
    fn from_ref(s: &AppState) -> Self {
        s.control.clone()
    }
}

/// The logged-in user, inserted by the auth middleware.
#[derive(Debug, Clone)]
struct CurrentUser(UserInfo);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// JSON error response `{ "error": "..." }`.
fn error(status: StatusCode, msg: impl std::fmt::Display) -> Response {
    (status, Json(json!({ "error": msg.to_string() }))).into_response()
}

/// Builds the HTTP router (separate from `serve` so it can be tested without a socket).
pub fn router(ctx: WebContext) -> Router {
    let state = AppState {
        control: ctx.control,
        join: Arc::new(ctx.join),
        users: Arc::new(Mutex::new(ctx.users)),
        sessions: Arc::default(),
        media: Arc::new(ctx.media),
        recording: Arc::default(),
        record_settings: Arc::default(),
        state_push: Arc::new(StatePush {
            tx: Arc::new(watch::Sender::new(Utf8Bytes::default())),
            started: Once::new(),
        }),
        secure_cookies: ctx.secure_cookies,
    };
    let protected = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/admin", get(admin_page))
        .route("/api/me", get(get_me))
        .route("/api/logout", post(logout))
        .route("/api/me/password", put(change_own_password))
        .route("/api/state", get(get_state))
        .route("/api/ws", any(state_socket))
        .route("/api/metronome", put(put_metronome))
        .route("/api/master", put(put_master))
        .route("/api/clients/{id}", put(put_client).delete(delete_client))
        .route("/api/downloads", get(get_downloads))
        .route("/download/{file}", get(download))
        .route("/api/sequences", get(list_sequences))
        .route(
            "/api/sequences/{name}",
            put(upload_sequence)
                .delete(delete_sequence)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD)),
        )
        .route("/api/sequences/{name}/load", post(load_sequence))
        .route("/api/sequence/unload", post(unload_sequence))
        .route("/api/sequence/transport", post(sequence_transport))
        .route("/api/sequence/mix", put(sequence_mix))
        .route("/api/record/start", post(record_start))
        .route("/api/record/stop", post(record_stop))
        .route("/api/record/sources", put(record_sources))
        .route("/api/record/settings", put(record_settings))
        .route("/api/recordings", get(list_recordings))
        .route("/recordings/{file}", get(download_recording))
        .route("/api/recordings/{file}", delete(delete_recording))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{name}", put(update_user).delete(delete_user))
        .layer(middleware::from_fn_with_state(state.clone(), require_login));
    Router::new()
        .route("/login", get(|| async { Html(LOGIN_HTML) }))
        .route("/api/login", post(login))
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/assets/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    STYLE_CSS,
                )
            }),
        )
        .merge(protected)
        .with_state(state)
}

/// Serves the panel (HTTPS when `tls` is given) until `shutdown` resolves.
pub async fn serve(
    addr: SocketAddr,
    ctx: WebContext,
    tls: Option<(PathBuf, PathBuf)>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let app = router(ctx);
    match tls {
        Some((cert, key)) => {
            // ring rather than aws-lc-rs: pure Rust + asm, no cmake/C toolchain in the
            // Docker build. Deprecated only for lacking post-quantum key exchange.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
            let handle = axum_server::Handle::<SocketAddr>::new();
            let h = handle.clone();
            tokio::spawn(async move {
                shutdown.await;
                h.graceful_shutdown(Some(Duration::from_secs(3)));
            });
            tracing::info!(%addr, "web control panel listening (https)");
            axum_server::bind_rustls(addr, config)
                .handle(handle)
                .serve(app.into_make_service())
                .await
        }
        None => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!(%addr, "web control panel listening (http, TLS disabled)");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
        }
    }
}

// ---------- Authentication ----------

fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            kv.trim()
                .strip_prefix(&format!("{COOKIE}="))
                .map(str::to_owned)
        })
}

async fn require_login(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let user = session_token(req.headers()).and_then(|t| {
        let name = lock(&s.sessions).user(&t)?.to_owned();
        lock(&s.users).get(&name)
    });
    match user {
        Some(u) => {
            req.extensions_mut().insert(CurrentUser(u));
            next.run(req).await
        }
        None => {
            let p = req.uri().path();
            if p.starts_with("/api/")
                || p.starts_with("/download/")
                || p.starts_with("/recordings/")
            {
                error(StatusCode::UNAUTHORIZED, "login required")
            } else {
                Redirect::to("/login").into_response()
            }
        }
    }
}

fn require_admin(user: &CurrentUser) -> Result<(), Response> {
    if user.0.admin {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, "admin role required"))
    }
}

fn cookie(state: &AppState, value: &str, max_age: u64) -> HeaderValue {
    let secure = if state.secure_cookies { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"
    ))
    .expect("cookie is ASCII")
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(State(s): State<AppState>, Json(b): Json<LoginBody>) -> Response {
    let users = s.users.clone();
    // Argon2 takes tens of ms: keep it off the async workers.
    let verified =
        tokio::task::spawn_blocking(move || lock(&users).verify(&b.username, &b.password))
            .await
            .ok()
            .flatten();
    match verified {
        Some(user) => {
            let token = lock(&s.sessions).create(&user.username);
            tracing::info!(user = %user.username, "web login");
            (
                [(
                    header::SET_COOKIE,
                    cookie(&s, &token, WebSessions::ttl().as_secs()),
                )],
                Json(user),
            )
                .into_response()
        }
        None => error(StatusCode::UNAUTHORIZED, "wrong user name or password"),
    }
}

async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(t) = session_token(&headers) {
        lock(&s.sessions).remove(&t);
    }
    (
        [(header::SET_COOKIE, cookie(&s, "", 0))],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

async fn get_me(Extension(u): Extension<CurrentUser>) -> Json<UserInfo> {
    Json(u.0)
}

async fn admin_page(Extension(u): Extension<CurrentUser>) -> Response {
    if u.0.admin {
        Html(ADMIN_HTML).into_response()
    } else {
        Redirect::to("/").into_response()
    }
}

#[derive(Deserialize)]
struct PasswordChange {
    current: String,
    new: String,
}

async fn change_own_password(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Json(b): Json<PasswordChange>,
) -> Response {
    let state = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut store = lock(&state.users);
        if store.verify(&u.0.username, &b.current).is_none() {
            return Err(error(StatusCode::FORBIDDEN, "current password is wrong"));
        }
        store
            .update(&u.0.username, Some(&b.new), None)
            .map_err(|e| error(StatusCode::BAD_REQUEST, e))?;
        Ok(store.audio_keys())
    })
    .await;
    match res {
        Ok(Ok(keys)) => dispatch(&s.control, ControlCommand::SetUsers(keys)),
        Ok(Err(r)) => r,
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ---------- User administration (admin only) ----------

async fn list_users(State(s): State<AppState>, Extension(u): Extension<CurrentUser>) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    Json(lock(&s.users).list()).into_response()
}

#[derive(Deserialize)]
struct NewUser {
    username: String,
    password: String,
    #[serde(default)]
    admin: bool,
}

#[derive(Deserialize)]
struct UserChange {
    password: Option<String>,
    admin: Option<bool>,
}

/// Runs a store mutation off the async workers (hashing) and pushes the new
/// credentials to the engine.
async fn mutate_users(
    s: &AppState,
    f: impl FnOnce(&mut UserStore) -> anyhow::Result<()> + Send + 'static,
) -> Response {
    let users = s.users.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut store = lock(&users);
        f(&mut store).map(|()| store.audio_keys())
    })
    .await;
    match res {
        Ok(Ok(keys)) => dispatch(&s.control, ControlCommand::SetUsers(keys)),
        Ok(Err(e)) => error(StatusCode::BAD_REQUEST, e),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn create_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Json(b): Json<NewUser>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    tracing::info!(by = %u.0.username, user = %b.username, admin = b.admin, "user created");
    mutate_users(&s, move |st| {
        st.create(b.username.trim(), &b.password, b.admin)
    })
    .await
}

async fn update_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
    Json(b): Json<UserChange>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let target = name.clone();
    let resp = mutate_users(&s, move |st| {
        st.update(&target, b.password.as_deref(), b.admin)
    })
    .await;
    if resp.status().is_success() {
        // A changed password or role logs the user out of the web panel.
        lock(&s.sessions).remove_user(&name);
    }
    resp
}

async fn delete_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let target = name.clone();
    let resp = mutate_users(&s, move |st| st.delete(&target)).await;
    if resp.status().is_success() {
        lock(&s.sessions).remove_user(&name);
        tracing::info!(by = %u.0.username, user = %name, "user deleted");
    }
    resp
}

// ---------- Mixer ----------

#[derive(Deserialize)]
struct MasterGain {
    gain: f32,
}

// ---------- Live state push (WebSocket) ----------

/// `GET /api/ws`: upgrades to a WebSocket that receives the [`ServerSnapshot`] JSON
/// every [`STATE_PUSH_INTERVAL`]. Replaces polling `/api/state`: no request headers,
/// TLS records or round trips per update, so far less traffic next to the audio.
async fn state_socket(
    State(s): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Response {
    // The session cookie is SameSite=Strict, but WebSockets are not bound by CORS:
    // refuse any page from another origin explicitly.
    if !same_origin(&headers, &uri) {
        return error(StatusCode::FORBIDDEN, "cross-origin WebSocket refused");
    }
    let token = session_token(&headers).unwrap_or_default();
    let push = s.state_push.clone();
    push.started.call_once(|| {
        tokio::spawn(pump_state(s.control.clone(), push.tx.clone()));
    });
    let rx = push.tx.subscribe();
    ws.on_upgrade(move |socket| stream_state(socket, rx, s, token))
}

/// True when the `Origin` header (sent by every browser) matches the requested host.
fn same_origin(headers: &HeaderMap, uri: &Uri) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true; // not a browser: the session cookie is the only credential
    };
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()));
    let origin_host = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, h)| h);
    host.is_some() && origin_host == host
}

/// Serializes the snapshot once per period for all subscribers.
async fn pump_state(control: ControlHandle, tx: Arc<watch::Sender<Utf8Bytes>>) {
    let mut tick = tokio::time::interval(STATE_PUSH_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if tx.receiver_count() == 0 {
            continue; // nobody watching: no serialization at all
        }
        match serde_json::to_string(&control.snapshot()) {
            Ok(json) => {
                tx.send_replace(json.into());
            }
            Err(e) => tracing::warn!("cannot serialize state: {e}"),
        }
    }
}

/// Forwards state updates to one browser until it leaves or its session ends.
async fn stream_state(
    mut socket: WebSocket,
    mut rx: watch::Receiver<Utf8Bytes>,
    s: AppState,
    token: String,
) {
    let mut check = tokio::time::interval(WS_SESSION_CHECK);
    check.tick().await; // the first tick is immediate
    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                // Utf8Bytes is reference-counted: no copy per browser.
                let json = rx.borrow_and_update().clone();
                if socket.send(Message::Text(json)).await.is_err() {
                    break;
                }
            }
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {} // pings are answered by axum; nothing else is expected
            },
            _ = check.tick() => {
                if lock(&s.sessions).user(&token).is_none() {
                    let frame = CloseFrame {
                        code: WS_CLOSE_UNAUTHORIZED,
                        reason: "login required".into(),
                    };
                    let _ = socket.send(Message::Close(Some(frame))).await;
                    break;
                }
            }
        }
    }
}

async fn get_state(State(c): State<ControlHandle>) -> Json<ServerSnapshot> {
    Json(c.snapshot())
}

async fn put_metronome(
    State(c): State<ControlHandle>,
    Json(s): Json<MetronomeSettings>,
) -> Response {
    dispatch(&c, ControlCommand::SetMetronome(s.sanitized()))
}

async fn put_master(State(c): State<ControlHandle>, Json(m): Json<MasterGain>) -> Response {
    dispatch(&c, ControlCommand::SetMasterGain(m.gain))
}

async fn put_client(
    State(c): State<ControlHandle>,
    Path(id): Path<u16>,
    Json(update): Json<ClientUpdate>,
) -> Response {
    dispatch(&c, ControlCommand::UpdateClient { id, update })
}

async fn delete_client(State(c): State<ControlHandle>, Path(id): Path<u16>) -> Response {
    dispatch(&c, ControlCommand::Kick { id })
}

fn dispatch(c: &ControlHandle, cmd: ControlCommand) -> Response {
    match c.send(cmd) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

// ---------- Client downloads ----------

/// JSON body of `GET /api/downloads`.
#[derive(Serialize)]
struct DownloadsInfo {
    audio_port: u16,
    public_audio_addr: Option<String>,
    clients: Vec<ClientBinary>,
}

async fn get_downloads(State(s): State<AppState>) -> Json<DownloadsInfo> {
    let j = &s.join;
    Json(DownloadsInfo {
        audio_port: j.audio_port,
        public_audio_addr: j.public_audio_addr.clone(),
        // Listing may hash new binaries (tens of ms): keep it off the async workers.
        clients: {
            let dir = j.clients.clone();
            tokio::task::spawn_blocking(move || dir.list())
                .await
                .unwrap_or_default()
        },
    })
}

/// Serves a file as an attachment. Read fully into memory: files are at most tens of
/// MB and downloads are rare, which avoids streaming dependencies.
async fn send_file(path: PathBuf, file: &str, content_type: &str) -> Response {
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type.to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{file}\""),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => {
            tracing::warn!(?path, "cannot read file: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "cannot read file")
        }
    }
}

async fn download(State(s): State<AppState>, Path(file): Path<String>) -> Response {
    match s.join.clients.resolve(&file) {
        Some(path) => send_file(path, &file, "application/octet-stream").await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ---------- Sequences ----------

fn ffmpeg(s: &AppState) -> Result<PathBuf, Response> {
    s.media.ffmpeg.clone().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "ffmpeg is not available on the server (needed for sequences and recording)",
        )
    })
}

async fn list_sequences(State(s): State<AppState>) -> Response {
    Json(json!({
        "ffmpeg": s.media.ffmpeg.is_some(),
        "files": s.media.library.list(),
    }))
    .into_response()
}

async fn upload_sequence(
    State(s): State<AppState>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let path = match s.media.library.upload_path(&name) {
        Ok(p) => p,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    if body.is_empty() {
        return error(StatusCode::BAD_REQUEST, "empty file");
    }
    match tokio::fs::write(&path, &body).await {
        Ok(()) => {
            tracing::info!(%name, bytes = body.len(), "sequence uploaded");
            StatusCode::CREATED.into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn delete_sequence(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    match s.media.library.path(&name) {
        Some(p) => match tokio::fs::remove_file(p).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
        },
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn load_sequence(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    let ffmpeg = match ffmpeg(&s) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(path) = s.media.library.path(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let map = s.media.channel_map;
    let decoded =
        tokio::task::spawn_blocking(move || sequence::decode(&ffmpeg, &path, &name, map)).await;
    match decoded {
        Ok(Ok(seq)) => {
            tracing::info!(name = %seq.name, seconds = seq.duration_s(), "sequence loaded");
            dispatch(
                &s.control,
                ControlCommand::LoadSequence(Some(Arc::new(seq))),
            )
        }
        Ok(Err(e)) => error(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn unload_sequence(State(c): State<ControlHandle>) -> Response {
    dispatch(&c, ControlCommand::LoadSequence(None))
}

async fn sequence_transport(
    State(c): State<ControlHandle>,
    Json(t): Json<SequenceTransport>,
) -> Response {
    dispatch(&c, ControlCommand::SequenceTransport(t))
}

async fn sequence_mix(
    State(c): State<ControlHandle>,
    Json(m): Json<SequenceMixUpdate>,
) -> Response {
    dispatch(&c, ControlCommand::SequenceMix(m))
}

// ---------- Recording ----------

async fn record_start(State(s): State<AppState>, Extension(u): Extension<CurrentUser>) -> Response {
    let ffmpeg = match ffmpeg(&s) {
        Ok(f) => f,
        Err(r) => return r,
    };
    if s.control.snapshot().record.active {
        return error(StatusCode::CONFLICT, "already recording");
    }
    let previous = lock(&s.recording).take();
    if let Some(prev) = previous {
        // A recording that ended on its own (ffmpeg stopped): reap its thread.
        tokio::task::spawn_blocking(move || prev.finish());
    }
    let settings = *lock(&s.record_settings);
    match recorder::start(&ffmpeg, &s.media.recordings_dir, settings) {
        Ok((tap, rec)) => {
            tracing::info!(by = %u.0.username, file = %rec.file, ?settings, "recording started");
            let file = rec.file.clone();
            *lock(&s.recording) = Some(rec);
            dispatch(
                &s.control,
                ControlCommand::StartRecording {
                    tap,
                    file,
                    stereo: settings.stereo,
                },
            )
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn record_stop(State(s): State<AppState>) -> Response {
    let resp = dispatch(&s.control, ControlCommand::StopRecording);
    let active = lock(&s.recording).take();
    if let Some(rec) = active {
        // Waits for ffmpeg to finalize the file, off the async workers.
        let _ = tokio::task::spawn_blocking(move || rec.finish()).await;
    }
    resp
}

async fn record_sources(
    State(c): State<ControlHandle>,
    Json(u): Json<RecordSourcesUpdate>,
) -> Response {
    dispatch(&c, ControlCommand::RecordSources(u))
}

/// Format and channels of the next recording (the current one is not affected).
async fn record_settings(
    State(s): State<AppState>,
    Json(settings): Json<RecordSettings>,
) -> Response {
    *lock(&s.record_settings) = settings;
    Json(settings).into_response()
}

async fn list_recordings(State(s): State<AppState>) -> Response {
    let settings = *lock(&s.record_settings);
    Json(json!({
        "ffmpeg": s.media.ffmpeg.is_some(),
        "settings": settings,
        "files": recorder::list(&s.media.recordings_dir),
    }))
    .into_response()
}

async fn download_recording(State(s): State<AppState>, Path(file): Path<String>) -> Response {
    let path = s.media.recordings_dir.join(&file);
    if !recorder::is_recording_name(&file) || !path.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    send_file(path, &file, recorder::content_type(&file)).await
}

async fn delete_recording(State(s): State<AppState>, Path(file): Path<String>) -> Response {
    if !recorder::is_recording_name(&file) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if s.control.snapshot().record.file.as_deref() == Some(file.as_str()) {
        return error(StatusCode::CONFLICT, "recording in progress");
    }
    match tokio::fs::remove_file(s.media.recordings_dir.join(&file)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_origin_must_match_host() {
        let uri: Uri = "/api/ws".parse().unwrap();
        let headers = |origin: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(
                header::HOST,
                HeaderValue::from_static("jam.example.com:8080"),
            );
            if let Some(o) = origin {
                h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
            }
            h
        };
        assert!(same_origin(
            &headers(Some("https://jam.example.com:8080")),
            &uri
        ));
        assert!(same_origin(&headers(None), &uri), "non-browser client");
        assert!(!same_origin(
            &headers(Some("https://evil.example:8080")),
            &uri
        ));
        assert!(!same_origin(
            &headers(Some("https://jam.example.com")),
            &uri
        ));
    }
}
