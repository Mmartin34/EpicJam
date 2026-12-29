//! # nmp-server
//!
//! The server is split into two planes that never block each other:
//!
//! - **Real-time audio plane** ([`engine`]): one dedicated OS thread that owns the
//!   UDP socket, the client [`session`]s, the [`mixer`] and the metronome. It is
//!   clocked by the server's monotonic clock (one tick per audio frame) and is
//!   the single source of timing for the whole session.
//! - **Control plane** ([`web`]): an async (tokio/axum) HTTP server for the
//!   browser UI. It talks to the engine only through the [`control`] module:
//!   a command queue (web -> engine) and a periodically published snapshot
//!   (engine -> web). Video or any future feature must live on this side.

pub mod chat;
pub mod config;
pub mod control;
pub mod diaglog;
pub mod downloads;
pub mod drumkits;
pub mod engine;
pub mod https_redirect;
pub mod lanprobe;
pub mod mixer;
pub mod prefs;
pub mod recorder;
pub mod rt;
pub mod sequence;
pub mod session;
pub mod stun;
pub mod tls;
pub mod users;
pub mod web;
