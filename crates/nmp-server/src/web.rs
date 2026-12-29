//! Web control panel (HTTPS + JSON API), with login and user administration.
//!
//! Runs on the tokio runtime, fully decoupled from the audio thread: handlers read
//! the latest snapshot or enqueue a [`ControlCommand`]. Slow work (password hashing,
//! sequence decoding, file I/O) runs in blocking tasks, never on the engine.
//!
//! Public: `GET /login`, `POST /api/login`, `GET /healthz`, `GET /assets/style.css`,
//! `GET /assets/favicon.svg`.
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
//! | GET    | `/api/ws`                         | WebSocket: state push            |
//! | GET    | `/api/chat`                       | WebSocket: chat + WebRTC signaling (see `chat`) |
//! | PUT    | `/api/metronome`                  | `MetronomeSettings`              |
//! | PUT    | `/api/metronome/sync`             | `{ enabled }`: follow the sequence click |
//! | GET    | `/api/drums`                      | -> styles, their meters and grooves |
//! | PUT    | `/api/drums`                      | `DrumUpdate` (partial): drum machine, for everyone |
//! | PUT    | `/api/master`                     | `{ gain }` of the recording      |
//! | PUT    | `/api/clients/{id}/mute`          | admin: `{ muted }` for everyone and the recording |
//! | POST   | `/api/soundcheck`                 | admin: `{ start }` start / cancel a soundcheck |
//! | PUT    | `/api/clients/{id}`               | `ClientUpdate` (partial): the recording mix |
//! | DELETE | `/api/clients/{id}`               | kick                             |
//! | GET    | `/api/downloads`                  | -> `DownloadsInfo`               |
//! | GET    | `/download/{file}`                | client binary                    |
//! | GET    | `/api/sequences`                  | -> library + ffmpeg availability |
//! | PUT    | `/api/sequences/{name}`           | raw file upload                  |
//! | DELETE | `/api/sequences/{name}`           |                                  |
//! | POST   | `/api/sequences/{name}/load`      | decode + load into the engine (`?tempo=true`: detect the click's tempo) |
//! | POST   | `/api/sequence/unload`            |                                  |
//! | POST   | `/api/sequence/transport`         | `{ play?, seek_s? }`             |
//! | PUT    | `/api/sequence/mix`               | `SequenceMixUpdate`              |
//! | POST   | `/api/record/start`, `/stop`      |                                  |
//! | PUT    | `/api/record/sources`             | `RecordSourcesUpdate`            |
//! | PUT    | `/api/record/settings`            | `{ format: mp3|flac, stereo }`   |
//! | GET    | `/api/recordings`                 | -> list + settings               |
//! | GET    | `/recordings/{file}`              | MP3 / FLAC download              |
//! | POST   | `/api/recordings/{file}/load`     | play it into the mix (SEQ strip) |
//! | DELETE | `/api/recordings/{file}`          | admin                            |
//! | GET    | `/api/users`                      | admin: list                      |
//! | POST   | `/api/users`                      | admin: `{ username, password, admin }` |
//! | PUT    | `/api/users/{name}`               | admin: `{ password?, admin? }`   |
//! | DELETE | `/api/users/{name}`               | admin                            |
//! | POST   | `/api/users/{name}/disconnect`    | admin: end its audio and web sessions |
//! | POST   | `/api/users/{name}/block`         | admin: `{ minutes? }` (none = until unblocked) |
//! | POST   | `/api/users/{name}/unblock`       | admin                            |
//! | POST   | `/api/server/stop`                | admin: stop the server (audio + panel) |
//! | GET    | `/api/admin/report`               | admin: troubleshooting archive (ZIP) |
//! | GET    | `/help`                           | help page                        |

use crate::chat::{ChatHub, IceConfig};
use crate::control::{
    ClientUpdate, ControlCommand, ControlHandle, DrumUpdate, RecordSourcesUpdate,
    SequenceMixUpdate, SequenceTransport, ServerSnapshot,
};
use crate::diaglog::DiagnosisLog;
use crate::downloads::{ClientBinary, ClientDir};
use crate::drumkits;
use crate::prefs::{JoinPort, Layout, LayoutStore};
use crate::recorder::{self, ActiveRecording, RecordSettings};
use crate::sequence::{self, ChannelMap, Library};
use crate::users::{UserInfo, UserStore, WebSessions};
use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::ConnectInfo;
use axum::extract::{DefaultBodyLimit, FromRef, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{any, delete, get, post, put};
use axum::{Extension, Json, Router};
use http_body_util::BodyExt;
use nmp_core::drums::{Meter, Style};
use nmp_core::metronome::MetronomeSettings;
use nmp_support::logs::LogTarget;
use nmp_support::report::Report;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify};
use tokio::time::MissedTickBehavior;

const INDEX_HTML: &str = include_str!("../web/index.html");
const LOGIN_HTML: &str = include_str!("../web/login.html");
const ADMIN_HTML: &str = include_str!("../web/admin.html");
const HELP_HTML: &str = include_str!("../web/help.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
/// Tab icon of every page (one file, so the pages cannot drift apart).
const FAVICON_SVG: &str = include_str!("../web/favicon.svg");
const INDEX_JS: &str = include_str!("../web/index.js");
const ADMIN_JS: &str = include_str!("../web/admin.js");
const LOGIN_JS: &str = include_str!("../web/login.js");
const CHAT_JS: &str = include_str!("../web/chat.js");
const LAYOUT_JS: &str = include_str!("../web/layout.js");
/// Largest chat/signaling message from a browser (an SDP offer is a few KB).
const CHAT_MAX_MESSAGE: usize = 64 * 1024;
/// Scripts are external files (no inline JS), so the policy can forbid inline
/// scripts: an injected `<script>` or `onerror=` would not run.
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                   img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; \
                   base-uri 'none'; form-action 'self'";
/// Failed logins allowed per client IP and per user name in [`LOGIN_WINDOW`].
const LOGIN_FAILURES: u32 = 5;
const LOGIN_WINDOW: Duration = Duration::from_secs(300);
/// Bound on tracked keys, so a flood of random names cannot grow memory.
const LOGIN_TRACKED_MAX: usize = 10_000;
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
    /// Port shown instead, set by an admin (NAT box forwarding another public port).
    pub port: Mutex<JoinPort>,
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
    /// Each account's control room layout.
    pub layouts: LayoutStore,
    /// Saved latency diagnoses.
    pub diagnoses: DiagnosisLog,
    pub media: Media,
    /// Mark cookies `Secure` (true when serving HTTPS).
    pub secure_cookies: bool,
    /// STUN server announced to the browsers' video chat.
    pub ice: IceConfig,
    /// Notified when an admin stops the server from the control room.
    pub stop: Arc<Notify>,
    pub support: Support,
}

/// What a troubleshooting archive needs besides the live state.
#[derive(Debug, Clone, Default)]
pub struct Support {
    /// The server's log files, if it writes any.
    pub logs: Option<LogTarget>,
    /// Effective configuration, secrets left out.
    pub config: String,
}

#[derive(Clone)]
struct AppState {
    control: ControlHandle,
    join: Arc<JoinInfo>,
    users: Arc<Mutex<UserStore>>,
    layouts: Arc<Mutex<LayoutStore>>,
    diagnoses: Arc<Mutex<DiagnosisLog>>,
    sessions: Arc<Mutex<WebSessions>>,
    media: Arc<Media>,
    recording: Arc<Mutex<Option<ActiveRecording>>>,
    record_settings: Arc<Mutex<RecordSettings>>,
    /// Changes of the drum machine, one at a time (see `put_drums`).
    drum_changes: Arc<tokio::sync::Mutex<()>>,
    state_push: Arc<StatePush>,
    login_failures: Arc<Mutex<LoginFailures>>,
    secure_cookies: bool,
    chat: Arc<ChatHub>,
    stop: Arc<Notify>,
    support: Arc<Support>,
}

/// Failed web logins per key (`ip:...` and `user:...`) in the current window.
#[derive(Default)]
struct LoginFailures(HashMap<String, (Instant, u32)>);

impl LoginFailures {
    fn blocked(&self, key: &str) -> bool {
        self.0
            .get(key)
            .is_some_and(|(since, n)| since.elapsed() < LOGIN_WINDOW && *n >= LOGIN_FAILURES)
    }

    fn record(&mut self, key: String) {
        if self.0.len() >= LOGIN_TRACKED_MAX {
            self.0
                .retain(|_, (since, _)| since.elapsed() < LOGIN_WINDOW);
            if self.0.len() >= LOGIN_TRACKED_MAX {
                return; // still full of fresh entries: under attack, keep the old ones
            }
        }
        let e = self.0.entry(key).or_insert((Instant::now(), 0));
        if e.0.elapsed() >= LOGIN_WINDOW {
            *e = (Instant::now(), 0);
        }
        e.1 += 1;
    }

    fn clear(&mut self, key: &str) {
        self.0.remove(key);
    }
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
        layouts: Arc::new(Mutex::new(ctx.layouts)),
        diagnoses: Arc::new(Mutex::new(ctx.diagnoses)),
        sessions: Arc::default(),
        media: Arc::new(ctx.media),
        recording: Arc::default(),
        record_settings: Arc::default(),
        drum_changes: Arc::default(),
        state_push: Arc::new(StatePush {
            tx: Arc::new(watch::Sender::new(Utf8Bytes::default())),
            started: Once::new(),
        }),
        login_failures: Arc::default(),
        secure_cookies: ctx.secure_cookies,
        chat: Arc::new(ChatHub::new(ctx.ice)),
        stop: ctx.stop,
        support: Arc::new(ctx.support),
    };
    // Saves the clients' diagnoses as they arrive (absent in tests without a runtime).
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(crate::diaglog::archive(
            state.control.clone(),
            state.diagnoses.clone(),
        ));
    }
    let protected = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/admin", get(admin_page))
        .route("/api/me", get(get_me))
        .route("/api/logout", post(logout))
        .route("/api/me/password", put(change_own_password))
        .route(
            "/api/me/layout",
            get(get_layout).put(put_layout).delete(reset_layout),
        )
        .route("/api/join", put(put_join))
        .route(
            "/api/diagnoses",
            get(list_diagnoses).delete(delete_diagnoses),
        )
        .route("/api/state", get(get_state))
        .route("/api/ws", any(state_socket))
        .route("/api/chat", any(chat_socket))
        .route("/api/metronome", put(put_metronome))
        .route("/api/metronome/sync", put(put_metronome_sync))
        .route("/api/drums", get(list_drums).put(put_drums))
        .route("/api/master", put(put_master))
        .route("/api/soundcheck", post(soundcheck))
        .route("/api/clients/{id}", put(put_client).delete(delete_client))
        .route("/api/clients/{id}/mute", put(mute_client))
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
        .route("/api/recordings/{file}/load", post(load_recording))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/{name}", put(update_user).delete(delete_user))
        .route("/api/users/{name}/disconnect", post(disconnect_user))
        .route("/api/users/{name}/block", post(block_user))
        .route("/api/users/{name}/unblock", post(unblock_user))
        .route("/api/server/stop", post(stop_server))
        .route("/api/admin/report", get(troubleshooting_report))
        .route("/help", get(|| async { Html(HELP_HTML) }))
        .layer(middleware::from_fn_with_state(state.clone(), require_login));
    // Lifts expired blocks (needs the tokio runtime; absent in some unit tests).
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(expire_blocks(state.clone()));
    }
    Router::new()
        .route("/login", get(|| async { Html(LOGIN_HTML) }))
        .route("/api/login", post(login))
        .route("/healthz", get(|| async { "ok" }))
        .route("/assets/style.css", get(|| asset("text/css", STYLE_CSS)))
        .route(
            "/assets/favicon.svg",
            get(|| asset("image/svg+xml", FAVICON_SVG)),
        )
        .route(
            "/assets/index.js",
            get(|| asset("text/javascript", INDEX_JS)),
        )
        .route(
            "/assets/admin.js",
            get(|| asset("text/javascript", ADMIN_JS)),
        )
        .route(
            "/assets/login.js",
            get(|| asset("text/javascript", LOGIN_JS)),
        )
        .route("/assets/chat.js", get(|| asset("text/javascript", CHAT_JS)))
        .route(
            "/assets/layout.js",
            get(|| asset("text/javascript", LAYOUT_JS)),
        )
        .merge(protected)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn asset(kind: &'static str, body: &'static str) -> Response {
    (
        [(header::CONTENT_TYPE, format!("{kind}; charset=utf-8"))],
        body,
    )
        .into_response()
}

/// Defense in depth on every response: no MIME sniffing, no framing (clickjacking),
/// no referrer leak, and a CSP that only allows our own scripts.
async fn security_headers(req: Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api/");
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    if api {
        // Live state (users, blocks, sessions) must never come back stale from a cache.
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

/// Serves the panel (HTTPS when `tls` is given) until `shutdown` resolves or an admin
/// stops the server from the panel (`ctx.stop`).
pub async fn serve(
    addr: SocketAddr,
    ctx: WebContext,
    tls: Option<(PathBuf, PathBuf)>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let panel_stop = ctx.stop.clone();
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown => {}
            _ = panel_stop.notified() => tracing::info!("stop requested from the control room"),
        }
        let _ = stop_tx.send(true);
    });
    let stopping = |extra: Duration| {
        let mut rx = stop_rx.clone();
        async move {
            let _ = rx.wait_for(|stop| *stop).await;
            tokio::time::sleep(extra).await;
        }
    };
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
            let stopped = stopping(Duration::ZERO);
            tokio::spawn(async move {
                stopped.await;
                h.graceful_shutdown(Some(GRACEFUL_SHUTDOWN));
            });
            tracing::info!(%addr, "web control panel listening (https; plain http redirected)");
            // Plain HTTP on this port is answered with a redirect to HTTPS.
            let acceptor = axum_server::tls_rustls::RustlsAcceptor::new(config)
                .acceptor(crate::https_redirect::RedirectPlainHttp);
            axum_server::bind(addr)
                .acceptor(acceptor)
                .handle(handle)
                .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                .await
        }
        None => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!(%addr, "web control panel listening (http, TLS disabled)");
            let server = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(stopping(Duration::ZERO));
            // Open WebSockets (state push, chat) would hold a graceful shutdown forever.
            tokio::select! {
                r = async { server.await } => r,
                _ = stopping(GRACEFUL_SHUTDOWN) => Ok(()),
            }
        }
    }
}

/// Time left to open connections when the server stops.
const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(3);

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
        lock(&s.users).get(&name).filter(|u| !u.blocked())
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

async fn login(
    State(s): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(b): Json<LoginBody>,
) -> Response {
    // Behind a reverse proxy every client has the proxy's IP: the per-user limit
    // still protects each account.
    let ip_key = format!("ip:{}", peer.ip());
    let user_key = format!("user:{}", b.username);
    {
        let f = lock(&s.login_failures);
        if f.blocked(&ip_key) || f.blocked(&user_key) {
            tracing::warn!(ip = %peer.ip(), user = %b.username, "web login refused: too many failures");
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed attempts, try again in a few minutes",
            );
        }
    }
    let users = s.users.clone();
    let username = b.username.clone();
    // Argon2 takes tens of ms: keep it off the async workers.
    let verified =
        tokio::task::spawn_blocking(move || lock(&users).verify(&b.username, &b.password))
            .await
            .ok()
            .flatten();
    match verified {
        Some(user) if user.blocked() => {
            tracing::warn!(ip = %peer.ip(), user = %user.username, "web login refused: account blocked");
            error(
                StatusCode::FORBIDDEN,
                "this account is temporarily blocked by an admin",
            )
        }
        Some(user) => {
            lock(&s.login_failures).clear(&user_key);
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
        None => {
            // One line per failure: easy to feed to fail2ban.
            tracing::warn!(ip = %peer.ip(), user = %username, "web login failed");
            let mut f = lock(&s.login_failures);
            f.record(ip_key);
            f.record(user_key);
            error(StatusCode::UNAUTHORIZED, "wrong user name or password")
        }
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

async fn get_me(Extension(u): Extension<CurrentUser>) -> Response {
    Json(json!({
        "username": u.0.username,
        "admin": u.0.admin,
        "version": nmp_core::VERSION,
    }))
    .into_response()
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
    let username = u.0.username.clone();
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
        Ok(Ok(keys)) => {
            let resp = dispatch(&s.control, ControlCommand::SetUsers(keys));
            if !resp.status().is_success() {
                return resp;
            }
            // Log out every other browser (a suspected leak is why people change
            // passwords), and keep this one logged in with a fresh session.
            let token = {
                let mut sessions = lock(&s.sessions);
                sessions.remove_user(&username);
                sessions.create(&username)
            };
            (
                [(
                    header::SET_COOKIE,
                    cookie(&s, &token, WebSessions::ttl().as_secs()),
                )],
                StatusCode::NO_CONTENT,
            )
                .into_response()
        }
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
        let layouts = s.layouts.clone();
        let user = name.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = lock(&layouts).remove(&user) {
                tracing::warn!("cannot remove the layout of {user}: {e:#}");
            }
        })
        .await;
        tracing::info!(by = %u.0.username, user = %name, "user deleted");
    }
    resp
}

/// Ends a user's live audio session (looked up in the latest snapshot) and logs
/// them out of every browser. They may log in again (see [`block_user`]).
fn end_user_sessions(s: &AppState, name: &str) {
    lock(&s.sessions).remove_user(name);
    for c in s
        .control
        .snapshot()
        .clients
        .iter()
        .filter(|c| c.name == name)
    {
        let _ = s.control.send(ControlCommand::Kick { id: c.id });
    }
}

async fn disconnect_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    if lock(&s.users).get(&name).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    end_user_sessions(&s, &name);
    tracing::info!(by = %u.0.username, user = %name, "user disconnected");
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct BlockBody {
    /// Block length; `None` (or 0) = until unblocked.
    minutes: Option<u64>,
}

/// Longest timed block: a year (beyond that, block until unblocked).
const MAX_BLOCK_MINUTES: u64 = 365 * 24 * 60;

async fn block_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
    Json(b): Json<BlockBody>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    if name == u.0.username {
        return error(StatusCode::BAD_REQUEST, "you cannot block yourself");
    }
    let until = b
        .minutes
        .filter(|&m| m > 0)
        .map(|m| crate::users::unix_now() + m.min(MAX_BLOCK_MINUTES) * 60);
    let target = name.clone();
    // The new keys exclude the user: the engine drops their session.
    let resp = mutate_users(&s, move |st| st.block(&target, until)).await;
    if resp.status().is_success() {
        end_user_sessions(&s, &name);
        tracing::info!(by = %u.0.username, user = %name, minutes = ?b.minutes, "user blocked");
    }
    resp
}

async fn unblock_user(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let target = name.clone();
    let resp = mutate_users(&s, move |st| st.unblock(&target)).await;
    if resp.status().is_success() {
        tracing::info!(by = %u.0.username, user = %name, "user unblocked");
    }
    resp
}

/// `POST /api/server/stop` (admin): stops the whole server (audio engine and panel),
/// like Ctrl+C or a service stop. A recording in progress is finished first. It does
/// not come back by itself: start it again from the OS (service, scheduled task).
async fn stop_server(State(s): State<AppState>, Extension(u): Extension<CurrentUser>) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    tracing::warn!(by = %u.0.username, "server stop requested from the control room");
    let _ = s.control.send(ControlCommand::StopRecording);
    let active = lock(&s.recording).take();
    if let Some(rec) = active {
        let _ = tokio::task::spawn_blocking(move || rec.finish()).await;
    }
    s.stop.notify_one();
    StatusCode::ACCEPTED.into_response()
}

/// `GET /api/admin/report` (admin): a ZIP to send to whoever helps with a problem:
/// server version and configuration (no secret), machine, live state (musicians,
/// link statistics, late ticks), client downloads and the log files. Built in a
/// blocking task, never by the engine.
async fn troubleshooting_report(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    tracing::info!(by = %u.0.username, "troubleshooting archive requested");
    let snapshot = s.control.snapshot();
    let built = tokio::task::spawn_blocking(move || {
        let mut r = Report::new();
        r.text(
            "server.txt",
            &format!(
                "EpicJam server {}\nuptime: {} s\n\n{}",
                nmp_core::VERSION,
                nmp_support::system::uptime().as_secs(),
                s.support.config
            ),
        );
        r.system();
        r.text(
            "state.json",
            &serde_json::to_string_pretty(&snapshot).unwrap_or_default(),
        );
        let clients: String = s
            .join
            .clients
            .list()
            .iter()
            .map(|c| format!("{}  {} bytes  id {}\n", c.file, c.size, c.fingerprint))
            .collect();
        r.text("client-downloads.txt", &clients);
        if let Some(logs) = &s.support.logs {
            r.logs(logs);
        }
        r.finish()
    })
    .await;
    match built {
        Ok(Ok(zip)) => (
            [
                (header::CONTENT_TYPE, "application/zip".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!(
                        "attachment; filename=\"{}\"",
                        nmp_support::report::file_name("server")
                    ),
                ),
            ],
            zip,
        )
            .into_response(),
        Ok(Err(e)) => {
            tracing::error!("troubleshooting archive: {e}");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot build the archive",
            )
        }
        Err(e) => {
            tracing::error!("troubleshooting archive task: {e}");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot build the archive",
            )
        }
    }
}

/// Lifts expired blocks and gives the engine the credentials back.
async fn expire_blocks(s: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let keys = {
            let mut users = lock(&s.users);
            users
                .expire_blocks(crate::users::unix_now())
                .then(|| users.audio_keys())
        };
        if let Some(keys) = keys {
            tracing::info!("user block expired");
            let _ = s.control.send(ControlCommand::SetUsers(keys));
        }
    }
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

// ---------- Video wall chat (WebSocket) ----------

/// `GET /api/chat`: text chat and WebRTC signaling relay for the video wall. Media
/// flows browser to browser; this socket only carries small JSON messages.
async fn chat_socket(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    headers: HeaderMap,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers, &uri) {
        return error(StatusCode::FORBIDDEN, "cross-origin WebSocket refused");
    }
    let token = session_token(&headers).unwrap_or_default();
    ws.max_message_size(CHAT_MAX_MESSAGE)
        .on_upgrade(move |socket| run_chat(socket, s, u.0.username, token))
}

async fn run_chat(mut socket: WebSocket, s: AppState, user: String, token: String) {
    let Some((id, mut rx)) = s.chat.join(&user) else {
        let frame = CloseFrame {
            code: 1013, // try again later
            reason: "chat full".into(),
        };
        let _ = socket.send(Message::Close(Some(frame))).await;
        return;
    };
    let mut check = tokio::time::interval(WS_SESSION_CHECK);
    check.tick().await;
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(text) => {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => s.chat.handle(id, &text),
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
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
    s.chat.leave(id);
}

async fn put_metronome(
    State(c): State<ControlHandle>,
    Json(s): Json<MetronomeSettings>,
) -> Response {
    dispatch(&c, ControlCommand::SetMetronome(s.sanitized()))
}

/// Menus of the drum machine: styles, the meters of each and the grooves in each meter.
async fn list_drums() -> Response {
    let styles: Vec<_> = Style::ALL
        .iter()
        .map(|s| {
            let in_meter = |&m: &Meter| {
                let grooves: Vec<_> = s.bars(m)?.grooves.iter().map(|g| g.name).collect();
                Some(json!({ "key": m, "beats": m.beats(), "grooves": grooves }))
            };
            let meters: Vec<_> = Meter::ALL.iter().filter_map(in_meter).collect();
            json!({ "key": s, "name": s.book().name, "meters": meters })
        })
        .collect();
    Json(json!({ "styles": styles })).into_response()
}

/// Drum machine: any logged-in user, like the metronome. The kit is decoded here the
/// first time it is played, so the engine only receives a reference. Requests take their
/// turn: a Stop must not overtake the Play before it, still decoding.
async fn put_drums(State(s): State<AppState>, Json(update): Json<DrumUpdate>) -> Response {
    let _turn = s.drum_changes.lock().await;
    let c = &s.control;
    let wanted = match update.kit {
        None if update.play == Some(true) => Some(c.snapshot().drums.kit),
        kit => kit,
    };
    let kit = match wanted {
        None => None,
        Some(id) => match tokio::task::spawn_blocking(move || drumkits::load(id)).await {
            Ok(Ok(kit)) => Some((id, kit)),
            failed => {
                tracing::error!("drum kit not loaded: {failed:?}");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "this drum kit could not be loaded",
                );
            }
        },
    };
    dispatch(c, ControlCommand::SetDrums { update, kit })
}

async fn put_master(State(c): State<ControlHandle>, Json(m): Json<MasterGain>) -> Response {
    dispatch(&c, ControlCommand::SetMasterGain(m.gain))
}

#[derive(Deserialize)]
struct Toggle {
    enabled: bool,
}

#[derive(Deserialize)]
struct Mute {
    muted: bool,
}

/// Mutes a musician for everyone (admin), e.g. a howling microphone.
async fn mute_client(
    State(c): State<ControlHandle>,
    Extension(u): Extension<CurrentUser>,
    Path(id): Path<u16>,
    Json(m): Json<Mute>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    tracing::info!(by = %u.0.username, client = id, muted = m.muted, "mute for everyone");
    let muted = m.muted;
    dispatch(&c, ControlCommand::MuteForAll { id, muted })
}

#[derive(Deserialize)]
struct SoundcheckBody {
    start: bool,
}

/// Starts (or cancels) a soundcheck (admin): return mixes muted for a few seconds,
/// every track measured, then every input gain set.
async fn soundcheck(
    State(c): State<ControlHandle>,
    Extension(u): Extension<CurrentUser>,
    Json(b): Json<SoundcheckBody>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    tracing::info!(by = %u.0.username, start = b.start, "soundcheck requested");
    dispatch(&c, ControlCommand::Soundcheck(b.start))
}

async fn put_metronome_sync(State(c): State<ControlHandle>, Json(t): Json<Toggle>) -> Response {
    dispatch(&c, ControlCommand::SetMetronomeSync(t.enabled))
}

async fn put_client(
    State(c): State<ControlHandle>,
    Path(id): Path<u16>,
    Json(update): Json<ClientUpdate>,
) -> Response {
    dispatch(&c, ControlCommand::UpdateClient { id, update })
}

async fn delete_client(
    State(c): State<ControlHandle>,
    Extension(u): Extension<CurrentUser>,
    Path(id): Path<u16>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    dispatch(&c, ControlCommand::Kick { id })
}

fn dispatch(c: &ControlHandle, cmd: ControlCommand) -> Response {
    match c.send(cmd) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(StatusCode::SERVICE_UNAVAILABLE, e),
    }
}

// ---------- Control room layout (per account) ----------

/// The caller's layout; `{}` (the page's default) when they never arranged it.
async fn get_layout(State(s): State<AppState>, Extension(u): Extension<CurrentUser>) -> Response {
    let layout = lock(&s.layouts)
        .get(&u.0.username)
        .cloned()
        .unwrap_or_default();
    Json(layout).into_response()
}

async fn put_layout(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Json(layout): Json<Layout>,
) -> Response {
    let layouts = s.layouts.clone();
    let user = u.0.username.clone();
    let res = tokio::task::spawn_blocking(move || lock(&layouts).set(&user, layout)).await;
    match res {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => {
            tracing::warn!(user = %u.0.username, "cannot save the layout: {e:#}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "cannot save the layout")
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn reset_layout(State(s): State<AppState>, Extension(u): Extension<CurrentUser>) -> Response {
    let layouts = s.layouts.clone();
    let user = u.0.username.clone();
    let res = tokio::task::spawn_blocking(move || lock(&layouts).remove(&user)).await;
    match res {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => {
            tracing::warn!(user = %u.0.username, "cannot reset the layout: {e:#}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "cannot reset the layout")
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Body of `PUT /api/join`: `null` (or 0) = the automatic port.
#[derive(Deserialize)]
struct JoinUpdate {
    port: Option<u16>,
}

/// Admin: the audio port musicians are told to use (the public one of a NAT box).
async fn put_join(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Json(b): Json<JoinUpdate>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let join = s.join.clone();
    let res = tokio::task::spawn_blocking(move || lock(&join.port).set(b.port)).await;
    match res {
        Ok(Ok(())) => {
            tracing::info!(by = %u.0.username, port = ?b.port, "join port changed");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Err(e)) => {
            tracing::warn!("cannot save the join port: {e:#}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "cannot save the port")
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ---------- Saved latency diagnoses ----------

async fn list_diagnoses(State(s): State<AppState>) -> Response {
    Json(lock(&s.diagnoses).list()).into_response()
}

/// Body of `DELETE /api/diagnoses`: the ids to remove, or `"all": true`.
#[derive(Deserialize)]
struct DiagnosesDelete {
    #[serde(default)]
    ids: Vec<u64>,
    #[serde(default)]
    all: bool,
}

/// Admin: removes saved diagnoses.
async fn delete_diagnoses(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Json(b): Json<DiagnosesDelete>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let log = s.diagnoses.clone();
    let res = tokio::task::spawn_blocking(move || {
        let ids = (!b.all).then_some(b.ids);
        lock(&log).remove(ids.as_deref())
    })
    .await;
    match res {
        Ok(Ok(n)) => {
            tracing::info!(by = %u.0.username, removed = n, "diagnoses removed");
            Json(json!({ "removed": n })).into_response()
        }
        Ok(Err(e)) => {
            tracing::warn!("cannot remove diagnoses: {e:#}");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot remove the diagnoses",
            )
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

// ---------- Client downloads ----------

/// JSON body of `GET /api/downloads`.
#[derive(Serialize)]
struct DownloadsInfo {
    audio_port: u16,
    public_audio_addr: Option<String>,
    /// Port set by an admin, shown instead of the one of the address.
    join_port: Option<u16>,
    clients: Vec<ClientBinary>,
}

async fn get_downloads(State(s): State<AppState>) -> Json<DownloadsInfo> {
    let j = &s.join;
    let join_port = lock(&j.port).get();
    Json(DownloadsInfo {
        audio_port: j.audio_port,
        public_audio_addr: j.public_audio_addr.clone(),
        join_port,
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

/// Streams the upload to `<name>.part` (never the whole file in memory), then renames
/// it, so a failed or oversized upload never leaves a truncated sequence. Admin only.
async fn upload_sequence(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
    body: Body,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    let path = match s.media.library.upload_path(&name) {
        Ok(p) => p,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let part = path.with_extension("part");
    match write_upload(body, &part).await {
        Ok(0) => {
            let _ = tokio::fs::remove_file(&part).await;
            error(StatusCode::BAD_REQUEST, "empty file")
        }
        Ok(bytes) => match tokio::fs::rename(&part, &path).await {
            Ok(()) => {
                tracing::info!(by = %u.0.username, %name, bytes, "sequence uploaded");
                StatusCode::CREATED.into_response()
            }
            Err(e) => {
                tracing::warn!(%name, "cannot store upload: {e}");
                error(StatusCode::INTERNAL_SERVER_ERROR, "cannot store the file")
            }
        },
        Err(resp) => {
            let _ = tokio::fs::remove_file(&part).await;
            resp
        }
    }
}

/// Copies the request body to `path`, enforcing [`MAX_UPLOAD`]. Returns the size.
async fn write_upload(mut body: Body, path: &std::path::Path) -> Result<usize, Response> {
    use tokio::io::AsyncWriteExt;
    let internal = |e: std::io::Error| {
        tracing::warn!(path = %path.display(), "upload failed: {e}");
        error(StatusCode::INTERNAL_SERVER_ERROR, "cannot store the file")
    };
    let mut file = tokio::fs::File::create(path).await.map_err(internal)?;
    let mut total = 0usize;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| error(StatusCode::BAD_REQUEST, "upload interrupted"))?;
        if let Ok(data) = frame.into_data() {
            total += data.len();
            if total > MAX_UPLOAD {
                return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "file too large"));
            }
            file.write_all(&data).await.map_err(internal)?;
        }
    }
    file.flush().await.map_err(internal)?;
    Ok(total)
}

async fn delete_sequence(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(name): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
    match s.media.library.path(&name) {
        Some(p) => match tokio::fs::remove_file(p).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => {
                tracing::warn!(%name, "cannot delete sequence: {e}");
                error(StatusCode::INTERNAL_SERVER_ERROR, "cannot delete the file")
            }
        },
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct LoadOptions {
    /// Analyse the click track (tempo, bar) for the metronome sync.
    #[serde(default)]
    tempo: bool,
}

async fn load_sequence(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(opts): Query<LoadOptions>,
) -> Response {
    let ffmpeg = match ffmpeg(&s) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let Some(path) = s.media.library.path(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let map = s.media.channel_map;
    let decoded = tokio::task::spawn_blocking(move || {
        sequence::decode(&ffmpeg, &path, &name, map, opts.tempo)
    })
    .await;
    match decoded {
        Ok(Ok(seq)) => {
            tracing::info!(name = %seq.name, seconds = seq.duration_s(), "sequence loaded");
            dispatch(
                &s.control,
                ControlCommand::LoadSequence(Some(Arc::new(seq))),
            )
        }
        Ok(Err(e)) => {
            // Details (ffmpeg output, paths) go to the log, not to the browser.
            tracing::warn!("cannot load sequence: {e:#}");
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "cannot decode this file (details in the server log)",
            )
        }
        Err(e) => {
            tracing::warn!("sequence decoding task failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "decoding failed")
        }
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
        Err(e) => {
            tracing::warn!("cannot start recording: {e:#}");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot start recording (details in the server log)",
            )
        }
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

/// Loads a recording in place of the sequence: everyone hears it through the SEQ
/// strip (level, mute, transport, R). Decoded off the audio thread, like sequences.
async fn load_recording(State(s): State<AppState>, Path(file): Path<String>) -> Response {
    let ffmpeg = match ffmpeg(&s) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let path = s.media.recordings_dir.join(&file);
    if !recorder::is_recording_name(&file) || !path.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if s.control.snapshot().record.file.as_deref() == Some(file.as_str()) {
        return error(StatusCode::CONFLICT, "recording in progress");
    }
    let decoded =
        tokio::task::spawn_blocking(move || sequence::decode_music(&ffmpeg, &path, &file)).await;
    match decoded {
        Ok(Ok(seq)) => {
            tracing::info!(name = %seq.name, seconds = seq.duration_s(), "recording loaded for playback");
            dispatch(
                &s.control,
                ControlCommand::LoadSequence(Some(Arc::new(seq))),
            )
        }
        Ok(Err(e)) => {
            tracing::warn!("cannot load recording: {e:#}");
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "cannot decode this recording (details in the server log)",
            )
        }
        Err(e) => {
            tracing::warn!("recording decoding task failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "decoding failed")
        }
    }
}

async fn delete_recording(
    State(s): State<AppState>,
    Extension(u): Extension<CurrentUser>,
    Path(file): Path<String>,
) -> Response {
    if let Err(r) = require_admin(&u) {
        return r;
    }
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
