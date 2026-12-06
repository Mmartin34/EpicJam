//! nmp-server entry point: starts the real-time audio engine, then the web panel.

use anyhow::Context;
use clap::Parser;
use nmp_server::config::ServerArgs;
use nmp_server::downloads::ClientDir;
use nmp_server::sequence::{self, ChannelMap, Library};
use nmp_server::users::UserStore;
use nmp_server::{engine, tls, web};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = ServerArgs::parse();
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    match &args.log_file {
        Some(path) => {
            let file = std::fs::File::create(path)
                .with_context(|| format!("cannot create log file {}", path.display()))?;
            tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .init();
        }
        None => tracing_subscriber::fmt().with_env_filter(filter()).init(),
    }
    if args.healthcheck {
        let port = args.http_bind.port();
        let ok = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            std::time::Duration::from_secs(2),
        )
        .is_ok();
        std::process::exit(if ok { 0 } else { 1 });
    }
    let data = args.data_dir.clone();
    let (users, generated) = UserStore::open(&data, args.admin_password.as_deref())
        .context("cannot open the users store")?;
    if let Some(pw) = generated {
        tracing::warn!(
            "first start: created user 'admin' with password '{pw}' (change it on the Users page)"
        );
        // For servers started in the background (Windows installer, services), where
        // nobody reads the first log lines. Deleted when an admin password changes.
        nmp_server::users::write_initial_password(&data, &pw)?;
    }
    let channel_map = ChannelMap::parse(&args.seq_channels).context("invalid NMP_SEQ_CHANNELS")?;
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

    let join = web::JoinInfo {
        clients: ClientDir::new(args.resolved_clients_dir()),
        audio_port: engine.local_addr.port(),
        public_audio_addr: args.public_audio_addr.clone(),
    };
    tracing::info!(dir = %join.clients.path().display(), count = join.clients.list().len(), "client downloads");
    let ctx = web::WebContext {
        control: engine.control.clone(),
        join,
        users,
        media: web::Media {
            ffmpeg,
            library: Library::new(data.join("sequences")),
            recordings_dir: data.join("recordings"),
            channel_map,
        },
        secure_cookies: tls.is_some() || args.cookie_secure,
    };
    web::serve(args.http_bind, ctx, tls, shutdown_signal())
        .await
        .context("web server failed")?;

    engine.stop();
    Ok(())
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
