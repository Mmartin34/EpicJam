//! Server configuration (CLI flags, overridable with environment variables for Docker).

use crate::users::AudioKeys;
use clap::Parser;
use nmp_core::protocol::DEFAULT_AUDIO_PORT;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// `0.0.0.0:7400`: the port clients assume when none is given.
fn default_audio_bind() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_AUDIO_PORT))
}

/// Command-line arguments.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "nmp-server",
    version = nmp_core::VERSION,
    about = "Low-latency networked music performance server"
)]
pub struct ServerArgs {
    /// UDP address for audio traffic.
    #[arg(long, env = "NMP_AUDIO_BIND", default_value_t = default_audio_bind())]
    pub audio_bind: SocketAddr,

    /// HTTP address for the web control panel.
    #[arg(long, env = "NMP_HTTP_BIND", default_value = "0.0.0.0:8080")]
    pub http_bind: SocketAddr,

    /// Initial jitter-buffer target per client, in frames (1 frame = 1.33 ms).
    #[arg(long, env = "NMP_JITTER_FRAMES", default_value_t = 2)]
    pub jitter_frames: u32,

    /// Keep each client's jitter buffer fixed instead of adapting it (by default its
    /// depth follows the late-arrival statistics of the last 15-30 s, down to 1 frame).
    #[arg(long, env = "NMP_JITTER_FIXED")]
    pub jitter_fixed: bool,

    /// Always use PCM16 in both directions. By default a link that shows queuing (RTT
    /// rise) or loss switches to ADPCM with redundant copies until it is clean again.
    #[arg(long, env = "NMP_CODEC_FIXED")]
    pub codec_fixed: bool,

    /// Always send the full return mix. By default, after 200 ms below -70 dBFS (nobody
    /// playing), mixes go out as silence frames of a few bytes (no added latency).
    #[arg(long, env = "NMP_NO_SILENCE_FRAMES")]
    pub no_silence_frames: bool,

    /// UDP address of the STUN server used by the browsers' video chat (separate from
    /// the audio port, which stays dedicated to the engine).
    #[arg(long, env = "NMP_STUN_BIND", default_value = "0.0.0.0:3478")]
    pub stun_bind: SocketAddr,

    /// Do not start the STUN server: browsers then only see each other's video on
    /// the same network (or through a TURN/STUN service of your own).
    #[arg(long, env = "NMP_NO_STUN")]
    pub no_stun: bool,

    /// Public STUN servers the browsers use for the video wall, comma-separated
    /// `stun:host[:port]`, or `none`. Browsers query them directly, so no extra port
    /// has to be forwarded to this server; the providers see the musicians' public IP
    /// addresses (never any media). `none` + a forwarded STUN port keeps it in-house.
    /// Two providers on different ports by default: some networks block UDP 3478.
    #[arg(
        long,
        env = "NMP_STUN_URLS",
        default_value = "stun:stun.cloudflare.com:3478,stun:stun.l.google.com:19302"
    )]
    pub stun_urls: String,

    /// Maximum number of simultaneous musicians.
    #[arg(long, env = "NMP_MAX_CLIENTS", default_value_t = 16)]
    pub max_clients: usize,

    /// Seconds without any packet before a client is dropped.
    #[arg(long, env = "NMP_CLIENT_TIMEOUT_SECS", default_value_t = 5)]
    pub client_timeout_secs: u64,

    /// Folder of client binaries offered for download on the web panel. Default: a
    /// `clients` folder next to the server executable, else `./dist/clients`.
    #[arg(long, env = "NMP_CLIENTS_DIR")]
    pub clients_dir: Option<PathBuf>,

    /// Audio address shown to musicians on the web panel (e.g. `jam.example.com:7400`),
    /// when it differs from what the browser uses (NAT, Docker port mapping, proxy).
    /// Default: the web page's host name + the audio port.
    #[arg(long, env = "NMP_PUBLIC_AUDIO_ADDR")]
    pub public_audio_addr: Option<String>,

    /// Persistent data: users, TLS certificate, sequences, recordings.
    #[arg(long, env = "NMP_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,

    /// Password of the `admin` account created on first start (no user yet). If unset,
    /// a random one is generated and printed once in the logs.
    #[arg(long, env = "NMP_ADMIN_PASSWORD", hide_env_values = true)]
    pub admin_password: Option<String>,

    /// Same as `--admin-password`, read from a file (first line), so the password
    /// never appears in a command line (installers, Docker secrets).
    #[arg(
        long,
        env = "NMP_ADMIN_PASSWORD_FILE",
        conflicts_with = "admin_password"
    )]
    pub admin_password_file: Option<PathBuf>,

    /// Serve plain HTTP instead of HTTPS (only behind a TLS-terminating reverse proxy).
    #[arg(long, env = "NMP_NO_TLS")]
    pub no_tls: bool,

    /// Mark the session cookie `Secure` even with `--no-tls`: set it when a reverse
    /// proxy serves the panel over HTTPS (default: Secure only when we serve HTTPS).
    #[arg(long, env = "NMP_COOKIE_SECURE")]
    pub cookie_secure: bool,

    /// Exit 0 if the web panel accepts TCP connections, 1 otherwise (container
    /// health check: the runtime image has no shell nor curl).
    #[arg(long)]
    pub healthcheck: bool,

    /// PEM certificate and key. Default: self-signed pair in `<data>/tls/`, generated
    /// on first start.
    #[arg(long, env = "NMP_TLS_CERT", requires = "tls_key")]
    pub tls_cert: Option<PathBuf>,
    #[arg(long, env = "NMP_TLS_KEY", requires = "tls_cert")]
    pub tls_key: Option<PathBuf>,

    /// Extra host names / IPs for the self-signed certificate (comma-separated).
    #[arg(long, env = "NMP_TLS_HOSTNAMES", value_delimiter = ',')]
    pub tls_hostnames: Vec<String>,

    /// ffmpeg executable (sequence decoding, recording). Default: `ffmpeg` next to the
    /// server executable (native packages ship one), else `ffmpeg` from the `PATH`.
    #[arg(long, env = "NMP_FFMPEG")]
    pub ffmpeg: Option<PathBuf>,

    /// Log file, rotated at each start and when it grows (the previous ones are kept as
    /// `<name>.1.log` ... `<name>.5.log`). Default: `<data>/logs/server.log`.
    #[arg(long, env = "NMP_LOG_FILE")]
    pub log_file: Option<PathBuf>,

    /// Log to the console only (no log file).
    #[arg(long, env = "NMP_NO_LOG_FILE", conflicts_with = "log_file")]
    pub no_log_file: bool,

    /// Create the data directory (admin account, secret, TLS certificate), then exit.
    /// Used by installers; a generated admin password is written to
    /// `<data>/initial-admin-password.txt`.
    #[arg(long)]
    pub init: bool,

    /// With `--init`: when accounts already exist, give the `admin` account the
    /// password of `--admin-password(-file)` (recreated if deleted, admin role, not
    /// blocked). Recovery for the machine's administrator (installers). No env
    /// variable on purpose: it must never stay set for normal starts.
    #[arg(long, requires = "init")]
    pub reset_admin: bool,

    /// Sequence channel mapping, 1-based: `music_left,music_right:click_left,click_right`.
    #[arg(long, env = "NMP_SEQ_CHANNELS", default_value = "1,2:4,5")]
    pub seq_channels: String,
}

impl ServerArgs {
    /// Password for the first `admin` account: `--admin-password` or the first line
    /// of `--admin-password-file`.
    pub fn initial_admin_password(&self) -> anyhow::Result<Option<String>> {
        use anyhow::Context;
        if let Some(path) = &self.admin_password_file {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            let line = text
                .trim_start_matches('\u{feff}') // UTF-8 BOM written by some editors / Inno Setup
                .lines()
                .next()
                .unwrap_or("")
                .trim_end_matches('\r');
            return Ok(Some(line.to_owned()));
        }
        Ok(self.admin_password.clone())
    }
    /// Log file to write (see `log_file`).
    pub fn resolved_log_file(&self) -> PathBuf {
        self.log_file
            .clone()
            .unwrap_or_else(|| self.data_dir.join("logs").join("server.log"))
    }

    /// Effective configuration for a troubleshooting archive. Lists fields one by one
    /// so a secret (admin password, its file) can never slip in.
    pub fn summary(&self) -> String {
        format!(
            "audio bind: {}\nhttp bind: {}\npublic audio address: {:?}\n\
             jitter frames: {} (fixed: {})\ncodec fixed: {}\nsilence frames: {}\nmax clients: {}\n\
             client timeout: {} s\nTLS: {} (cookie secure: {})\nSTUN: {} on {} / urls {}\n\
             data dir: {}\nclients dir: {}\nffmpeg: {}\nsequence channels: {}\n",
            self.audio_bind,
            self.http_bind,
            self.public_audio_addr,
            self.jitter_frames,
            self.jitter_fixed,
            self.codec_fixed,
            !self.no_silence_frames,
            self.max_clients,
            self.client_timeout_secs,
            if self.no_tls { "off" } else { "on" },
            self.cookie_secure,
            if self.no_stun { "off" } else { "on" },
            self.stun_bind,
            self.stun_urls,
            self.data_dir.display(),
            self.resolved_clients_dir().display(),
            self.resolved_ffmpeg().display(),
            self.seq_channels,
        )
    }

    /// ffmpeg to use (see `ffmpeg`).
    pub fn resolved_ffmpeg(&self) -> PathBuf {
        if let Some(f) = &self.ffmpeg {
            return f.clone();
        }
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join(name)))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("ffmpeg"))
    }

    /// Folder scanned for downloadable clients (see `clients_dir`).
    pub fn resolved_clients_dir(&self) -> PathBuf {
        if let Some(dir) = &self.clients_dir {
            return dir.clone();
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("clients")))
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| PathBuf::from("dist/clients"))
    }

    pub fn engine_config(
        &self,
        users: Arc<AudioKeys>,
        secret: nmp_core::auth::Key,
    ) -> EngineConfig {
        EngineConfig {
            bind: self.audio_bind,
            users,
            secret,
            jitter_target: self.jitter_frames,
            jitter_auto: !self.jitter_fixed,
            adaptive_codec: !self.codec_fixed,
            silence_frames: !self.no_silence_frames,
            max_clients: self.max_clients,
            client_timeout: Duration::from_secs(self.client_timeout_secs),
            ..EngineConfig::default()
        }
    }
}

/// Upper bound of adaptive server jitter buffers (frames, 32 ms).
pub const AUTO_JITTER_MAX: u32 = 24;

/// Runtime configuration of the audio engine (independent of the CLI, easy to build in tests).
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub bind: SocketAddr,
    /// Jitter buffer target depth (frames).
    pub jitter_target: u32,
    /// Jitter buffer capacity (frames) = maximum reorder window.
    pub jitter_capacity: usize,
    /// Adaptive jitter buffers (see `nmp_core::jitter`), between 1 and
    /// [`AUTO_JITTER_MAX`] frames.
    pub jitter_auto: bool,
    /// Adaptive link modes (see `nmp_core::link`); `false` = PCM16 only.
    pub adaptive_codec: bool,
    /// Quiet return mixes sent as silence frames (see `nmp_core::link::SilenceGate`).
    pub silence_frames: bool,
    pub max_clients: usize,
    pub client_timeout: Duration,
    /// How often the engine publishes a snapshot for the web UI.
    pub snapshot_interval: Duration,
    /// Length of a soundcheck (`nmp_core::loudness`).
    pub soundcheck: Duration,
    /// Credentials accepted by the audio handshake (updated later with `SetUsers`).
    pub users: Arc<AudioKeys>,
    /// Server secret keying handshake cookies and decoy salts (`users::server_secret`).
    pub secret: nmp_core::auth::Key,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            bind: default_audio_bind(),
            jitter_target: 2,
            jitter_capacity: 128,
            jitter_auto: true,
            adaptive_codec: true,
            silence_frames: true,
            max_clients: 16,
            client_timeout: Duration::from_secs(5),
            snapshot_interval: Duration::from_millis(100),
            // Long enough for a phrase or two of normal playing.
            soundcheck: Duration::from_secs(8),
            users: Arc::default(),
            secret: crate::users::random_bytes(),
        }
    }
}
