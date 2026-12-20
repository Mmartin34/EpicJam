//! nmp-server entry point: starts the real-time audio engine, then the web panel.

use anyhow::Context;
use clap::Parser;
use nmp_server::chat::IceConfig;
use nmp_server::config::ServerArgs;
use nmp_server::downloads::ClientDir;
use nmp_server::sequence::{self, ChannelMap, Library};
use nmp_server::users::UserStore;
use nmp_server::{engine, stun, tls, web};
use nmp_support::logs::{self, LogTarget, RotatingFile};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = ServerArgs::parse();
    // Before any log file is touched: the container runs it every few seconds.
    if args.healthcheck {
        let port = args.http_bind.port();
        let ok = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_secs(2),
        )
        .is_ok();
        std::process::exit(if ok { 0 } else { 1 });
    }
    let log_target = init_logging(&args);
    let result = run(args, log_target).await;
    if let Err(e) = &result {
        tracing::error!("{e:#}");
    }
    logs::mark_clean_exit();
    result
}

/// Crash notes, console and log file (--log-file, default <data>/logs/server.log,
/// rotated at each start). A log file that cannot be opened (read-only data folder)
/// only leaves the console.
fn init_logging(args: &ServerArgs) -> Option<LogTarget> {
    nmp_support::crash::install();
    let target = if args.no_log_file {
        None
    } else {
        Some(LogTarget::from_path(&args.resolved_log_file()))
    };
    match target.map(|t| (RotatingFile::open(t.clone()), t)) {
        Some((Ok(file), target)) => {
            let crashed = target.previous_run_crashed();
            logs::init("info", Some((file, "info")));
            tracing::info!(path = %target.path(0).display(), "log file");
            if crashed {
                tracing::warn!(
                    "the previous run did not end normally (see {})",
                    target.path(1).display()
                );
            }
            Some(target)
        }
        Some((Err(e), target)) => {
            logs::init("info", None);
            tracing::warn!(dir = %target.dir().display(), "no log file: {e}");
            None
        }
        None => {
            logs::init("info", None);
            None
        }
    }
}

async fn run(args: ServerArgs, log_target: Option<LogTarget>) -> anyhow::Result<()> {
    let data = args.data_dir.clone();
    tracing::info!("EpicJam server {}", nmp_core::VERSION);
    // A relative default ("data") depends on the working directory: show where the
    // accounts really live, so a server started from elsewhere is easy to spot.
    tracing::info!(data = %std::path::absolute(&data).unwrap_or_else(|_| data.clone()).display(), "data directory");
    let admin_password = args.initial_admin_password()?;
    let (mut users, generated) =
        UserStore::open(&data, admin_password.as_deref()).context("cannot open the users store")?;
    if args.reset_admin {
        let pw = admin_password
            .as_deref()
            .context("--reset-admin needs --admin-password or --admin-password-file")?;
        users
            .reset_admin(pw)
            .context("cannot reset the admin password")?;
        tracing::warn!("password of the 'admin' account reset from the command line");
    }
    if let Some(pw) = generated {
        tracing::warn!(
            "first start: created user 'admin' with password '{pw}' (change it on the Users page)"
        );
        // For servers started in the background (Windows installer, services), where
        // nobody reads the first log lines. Deleted when an admin password changes.
        nmp_server::users::write_initial_password(&data, &pw)?;
    }
    let channel_map = ChannelMap::parse(&args.seq_channels).context("invalid NMP_SEQ_CHANNELS")?;
    let public_stun = nmp_server::chat::parse_stun_urls(&args.stun_urls)
        .map_err(|e| anyhow::anyhow!("invalid NMP_STUN_URLS: {e}"))?;
    if !public_stun.is_empty() {
        tracing::info!(urls = ?public_stun, "public STUN for the video wall (browsers query it directly)");
    }
    let ffmpeg_path = args.resolved_ffmpeg();
    let ffmpeg = sequence::ffmpeg_available(&ffmpeg_path).then(|| ffmpeg_path.clone());
    if ffmpeg.is_none() {
        tracing::warn!(ffmpeg = %ffmpeg_path.display(), "ffmpeg not found: sequences and recording disabled");
    }
    let tls = if args.no_tls {
        None
    } else if let (Some(c), Some(k)) = (&args.tls_cert, &args.tls_key) {
        Some((c.clone(), k.clone()))
    } else {
        Some(tls::ensure_certificate(&data, &args.tls_hostnames)?)
    };

    if let Some(fp) = tls
        .as_ref()
        .and_then(|(cert, _)| tls::certificate_fingerprint(cert))
    {
        tracing::info!("TLS certificate SHA-256: {fp}");
    }
    let secret =
        nmp_server::users::server_secret(&data).context("cannot open the server secret")?;
    if args.init {
        tracing::info!(data = %data.display(), "data directory initialized");
        return Ok(());
    }
    let engine = engine::spawn(args.engine_config(users.audio_keys(), secret))
        .context("failed to start audio engine")?;

    // Video chat STUN: own socket and thread, never the engine's. A busy port only
    // disables it (browsers on the same network still see each other).
    let stun_shutdown = Arc::new(AtomicBool::new(false));
    let stun_port = if args.no_stun {
        None
    } else {
        match stun::spawn(args.stun_bind, stun_shutdown.clone()) {
            Ok(addr) => Some(addr.port()),
            Err(e) => {
                tracing::warn!(bind = %args.stun_bind, "STUN server not started: {e}");
                None
            }
        }
    };
    let ice = IceConfig {
        stun_port,
        stun_host: args.public_audio_addr.as_deref().map(host_of),
        public_urls: public_stun,
    };

    let join = web::JoinInfo {
        clients: ClientDir::new(args.resolved_clients_dir()),
        audio_port: engine.local_addr.port(),
        public_audio_addr: args.public_audio_addr.clone(),
        port: std::sync::Mutex::new(nmp_server::prefs::JoinPort::open(&data)),
    };
    tracing::info!(dir = %join.clients.path().display(), count = join.clients.list().len(), "client downloads");
    let ctx = web::WebContext {
        control: engine.control.clone(),
        join,
        users,
        layouts: nmp_server::prefs::LayoutStore::open(&data),
        diagnoses: nmp_server::diaglog::DiagnosisLog::open(&data),
        media: web::Media {
            ffmpeg,
            library: Library::new(data.join("sequences")),
            recordings_dir: data.join("recordings"),
            channel_map,
        },
        secure_cookies: tls.is_some() || args.cookie_secure,
        ice,
        stop: Default::default(),
        support: web::Support {
            logs: log_target,
            config: args.summary(),
        },
    };
    web::serve(args.http_bind, ctx, tls, shutdown_signal())
        .await
        .context("web server failed")?;

    stun_shutdown.store(true, Ordering::Relaxed);
    engine.stop();
    Ok(())
}

/// Host part of a `host:port` / `[v6]:port` address.
fn host_of(addr: &str) -> String {
    let addr = addr.trim();
    if let Some(rest) = addr.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest).to_owned();
    }
    match addr.rsplit_once(':') {
        Some((host, _)) if !host.contains(':') => host.to_owned(),
        _ => addr.to_owned(),
    }
}

/// Resolves on Ctrl+C, or SIGTERM on Unix (what `docker stop` sends).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown requested");
}
