//! Server configuration (CLI flags, overridable with environment variables for Docker).

use clap::Parser;
use std::net::SocketAddr;
use std::time::Duration;

/// Command-line arguments.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "nmp-server",
    version,
    about = "Low-latency networked music performance server"
)]
pub struct ServerArgs {
    /// UDP address for audio traffic.
    #[arg(long, env = "NMP_AUDIO_BIND", default_value = "0.0.0.0:7400")]
    pub audio_bind: SocketAddr,

    /// HTTP address for the web control panel.
    #[arg(long, env = "NMP_HTTP_BIND", default_value = "0.0.0.0:8080")]
    pub http_bind: SocketAddr,

    /// Initial jitter-buffer target per client, in frames (1 frame = 2.67 ms).
    #[arg(long, env = "NMP_JITTER_FRAMES", default_value_t = 2)]
    pub jitter_frames: u32,

    /// Maximum number of simultaneous musicians.
    #[arg(long, env = "NMP_MAX_CLIENTS", default_value_t = 16)]
    pub max_clients: usize,

    /// Seconds without any packet before a client is dropped.
    #[arg(long, env = "NMP_CLIENT_TIMEOUT_SECS", default_value_t = 5)]
    pub client_timeout_secs: u64,
}

impl ServerArgs {
    pub fn engine_config(&self) -> EngineConfig {
        EngineConfig {
            bind: self.audio_bind,
            jitter_target: self.jitter_frames,
            max_clients: self.max_clients,
            client_timeout: Duration::from_secs(self.client_timeout_secs),
            ..EngineConfig::default()
        }
    }
}

/// Runtime configuration of the audio engine (independent of the CLI, easy to build in tests).
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub bind: SocketAddr,
    /// Jitter buffer target depth (frames).
    pub jitter_target: u32,
    /// Jitter buffer capacity (frames) = maximum reorder window.
    pub jitter_capacity: usize,
    pub max_clients: usize,
    pub client_timeout: Duration,
    /// How often the engine publishes a snapshot for the web UI.
    pub snapshot_interval: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:7400".parse().expect("valid literal"),
            jitter_target: 2,
            jitter_capacity: 64,
            max_clients: 16,
            client_timeout: Duration::from_secs(5),
            snapshot_interval: Duration::from_millis(100),
        }
    }
}
