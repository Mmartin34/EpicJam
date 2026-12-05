//! Web control panel (HTTP + JSON API).
//!
//! Runs on the tokio runtime, fully decoupled from the audio thread: handlers only
//! read the latest snapshot or enqueue a [`ControlCommand`].
//!
//! | Method | Path                 | Body                         |
//! |--------|----------------------|------------------------------|
//! | GET    | `/`                  | control panel (HTML)         |
//! | GET    | `/healthz`           | liveness probe               |
//! | GET    | `/api/state`         | -> `ServerSnapshot`          |
//! | PUT    | `/api/metronome`     | `MetronomeSettings`          |
//! | PUT    | `/api/master`        | `{ "gain": f32 }`            |
//! | PUT    | `/api/clients/{id}`  | `ClientUpdate` (partial)     |
//! | DELETE | `/api/clients/{id}`  | kick the client              |
//!
//! Security note: there is no authentication yet. Expose the HTTP port only on a
//! trusted network or behind a reverse proxy with authentication.

use crate::control::{ClientUpdate, ControlCommand, ControlHandle, ServerSnapshot};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, put};
use axum::{Json, Router};
use nmp_core::metronome::MetronomeSettings;
use serde::Deserialize;
use std::net::SocketAddr;

const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Deserialize)]
struct MasterGain {
    gain: f32,
}

/// Builds the HTTP router (separate from `serve` so it can be tested without a socket).
pub fn router(control: ControlHandle) -> Router {
    Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/state", get(get_state))
        .route("/api/metronome", put(put_metronome))
        .route("/api/master", put(put_master))
        .route("/api/clients/{id}", put(put_client).delete(delete_client))
        .with_state(control)
}

/// Serves the control panel until `shutdown` resolves.
pub async fn serve(
    addr: SocketAddr,
    control: ControlHandle,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "web control panel listening");
    axum::serve(listener, router(control))
        .with_graceful_shutdown(shutdown)
        .await
}

async fn get_state(State(c): State<ControlHandle>) -> Json<ServerSnapshot> {
    Json(c.snapshot())
}

async fn put_metronome(
    State(c): State<ControlHandle>,
    Json(s): Json<MetronomeSettings>,
) -> StatusCode {
    dispatch(&c, ControlCommand::SetMetronome(s.sanitized()))
}

async fn put_master(State(c): State<ControlHandle>, Json(m): Json<MasterGain>) -> StatusCode {
    dispatch(&c, ControlCommand::SetMasterGain(m.gain))
}

async fn put_client(
    State(c): State<ControlHandle>,
    Path(id): Path<u16>,
    Json(update): Json<ClientUpdate>,
) -> StatusCode {
    dispatch(&c, ControlCommand::UpdateClient { id, update })
}

async fn delete_client(State(c): State<ControlHandle>, Path(id): Path<u16>) -> StatusCode {
    dispatch(&c, ControlCommand::Kick { id })
}

fn dispatch(c: &ControlHandle, cmd: ControlCommand) -> StatusCode {
    match c.send(cmd) {
        Ok(()) => StatusCode::ACCEPTED,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}
