#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use axum::Router;
use axum::routing::get;
use sea_orm::{ConnectOptions, Database};
use tokio_util::sync::CancellationToken;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tracing_subscriber::filter::ParseError;
use tracing_subscriber::{EnvFilter, fmt, prelude::*};
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

use alia_server::auth::ensure_server_keypair;
use alia_server::config::ServerConfig;
use alia_server::discovery::{ServerDiscoveryAdvertisement, ServerDiscoveryAnnouncement};
use alia_server::event::EventBus;
use alia_server::migrations::run_sql_migrations;
use alia_server::module::ServerBuilder;
use alia_server::oobe;
use alia_server::{api, openapi, ws};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let needs_setup = oobe::bootstrap::needs_setup();
    let config_path = ServerConfig::discover_config_path();
    let preloaded_config = if needs_setup {
        None
    } else {
        Some(
            ServerConfig::load(Path::new(&config_path))
                .context(format!("failed to load config from '{config_path}'"))?,
        )
    };

    // 1. Initialize tracing. RUST_LOG still wins over server.log_level.
    tracing_subscriber::registry()
        .with(fmt::layer())
        .with(default_env_filter(
            preloaded_config
                .as_ref()
                .map(|config| config.server.log_level.as_str()),
        )?)
        .init();

    // 2. Check if we need OOBE setup
    if needs_setup {
        run_oobe().await?;
        // After OOBE completes we restart into normal mode.
        // In production this would re-exec; for now just fall through.
    }

    // 3. Load configuration (now guaranteed to exist)
    let config = match preloaded_config {
        Some(config) => config,
        None => ServerConfig::load(Path::new(&config_path))
            .context(format!("failed to load config from '{config_path}'"))?,
    };
    let config = Arc::new(config);
    tracing::info!(path = %config_path, config_dir = %config.config_dir.display(), "configuration loaded");

    let server_keypair =
        ensure_server_keypair(&config.auth.server_keypair_path).with_context(|| {
            format!(
                "failed to ensure server keypair at {}",
                config.auth.server_keypair_path.display()
            )
        })?;
    tracing::info!(
        keypair_path = %config.auth.server_keypair_path.display(),
        public_key_len = server_keypair.public_key_bytes().len(),
        "server keypair ready"
    );

    run_server(config).await
}

fn default_env_filter(config_log_level: Option<&str>) -> Result<EnvFilter, ParseError> {
    let base_filter =
        std::env::var("RUST_LOG").unwrap_or_else(|_| config_log_level.unwrap_or("info").to_owned());
    let filter = EnvFilter::new(base_filter);
    Ok(filter
        .add_directive("sqlx::query=warn".parse()?)
        .add_directive("sqlx::postgres::notice=warn".parse()?))
}

fn frontend_dist_dir() -> Option<PathBuf> {
    let candidates = std::env::var_os("ALIA_FRONTEND_DIST")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            PathBuf::from("packages/alia-frontend/dist"),
            PathBuf::from("alia-frontend/dist"),
            PathBuf::from("dist"),
        ]);

    candidates
        .filter(|path| path.join("index.html").is_file())
        .next()
}

fn attach_frontend<S>(app: Router<S>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let Some(dist) = frontend_dist_dir() else {
        return app;
    };

    tracing::info!(dist = %dist.display(), "serving alia frontend static assets");
    let index = dist.join("index.html");
    app.fallback_service(ServeDir::new(dist).not_found_service(ServeFile::new(index)))
}

/// OOBE flow: start a minimal setup server and CLI listener.
async fn run_oobe() -> anyhow::Result<()> {
    use oobe::bootstrap::{SetupResult, print_banner, spawn_cli_listener};
    use oobe::routes::{OobeState, routes};
    use tokio::sync::watch;

    const OOBE_PORT: u16 = 3000;

    // Channel to signal setup completion from either CLI or HTTP
    let (done_tx, mut done_rx) = watch::channel::<Option<SetupResult>>(None);
    let done_tx = Arc::new(done_tx);

    // Print CLI banner
    print_banner(OOBE_PORT);

    // Spawn CLI key listener (blocking thread)
    spawn_cli_listener((*done_tx).clone());

    // Build minimal Axum app with setup routes
    let oobe_state = OobeState {
        done_tx: done_tx.clone(),
    };
    let app = Router::new()
        .merge(routes())
        .layer(CorsLayer::permissive())
        .with_state(oobe_state);
    let app = attach_frontend(app);

    let discovery =
        match ServerDiscoveryAdvertisement::start(ServerDiscoveryAnnouncement::oobe(OOBE_PORT)) {
            Ok(discovery) => discovery,
            Err(error) => {
                tracing::warn!(error = %error, "failed to advertise OOBE server discovery");
                None
            }
        };

    // Bind setup server
    let addr = format!("0.0.0.0:{OOBE_PORT}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .context(format!("failed to bind OOBE server to {addr}"))?;
    tracing::info!("OOBE setup server listening on {addr}");

    // Run server until setup completes
    let server = axum::serve(listener, app);
    tokio::select! {
        result = server => {
            result?;
        }
        _ = done_rx.wait_for(|v| v.is_some()) => {}
    }

    let result = done_rx.borrow().clone();
    match result {
        Some(SetupResult::ConfigReady(path)) => {
            tracing::info!(path = %path.display(), "config ready — starting server");
        }
        Some(SetupResult::Cancelled) => {
            eprintln!("  Setup cancelled.");
            std::process::exit(0);
        }
        None => {
            // Server exited without setup completing
            anyhow::bail!("OOBE server exited unexpectedly");
        }
    }

    if let Some(discovery) = discovery {
        discovery.shutdown();
    }

    Ok(())
}

/// Normal server startup with a loaded config.
async fn run_server(config: Arc<ServerConfig>) -> anyhow::Result<()> {
    // Connect to PostgreSQL
    let mut db_opts = ConnectOptions::new(&config.database.url);
    db_opts
        .max_connections(config.database.max_connections)
        .min_connections(config.database.min_connections);
    let db = Database::connect(db_opts).await.context(format!(
        "failed to connect to database at '{}'",
        config.database.url
    ))?;
    tracing::info!("connected to database");

    let migrations_dir = if Path::new("packages/alia-server/migrations").is_dir() {
        Path::new("packages/alia-server/migrations")
    } else {
        Path::new("migrations")
    };
    run_sql_migrations(&db, migrations_dir).await?;

    // Create EventBus
    let event_bus = EventBus::new(1024);

    // Create CancellationToken for graceful shutdown
    let cancel_token = CancellationToken::new();

    // Build server via ServerBuilder (init + start all modules and channels)
    let state = ServerBuilder::new(config.clone(), db, event_bus.clone(), cancel_token.clone())
        .build()
        .await
        .context("failed to initialize server modules")?;
    tracing::info!("all modules and channels initialized and started");

    // Build Axum router
    let app = Router::new()
        .merge(api::routes())
        .route("/api/v1/ws", get(ws::ws_handler))
        .merge(Scalar::with_url("/scalar", openapi::ApiDoc::openapi()))
        .layer(CorsLayer::permissive())
        .with_state(state.clone());
    let app = attach_frontend(app);

    let discovery = match ServerDiscoveryAdvertisement::start(
        ServerDiscoveryAnnouncement::from_config(&config),
    ) {
        Ok(discovery) => discovery,
        Err(error) => {
            tracing::warn!(error = %error, "failed to advertise server discovery");
            None
        }
    };

    #[cfg(feature = "channel-embedded")]
    {
        let grpc_addr = format!("{}:{}", config.server.host, config.server.port + 1)
            .parse()
            .context("failed to parse embedded audio ingress gRPC address")?;
        let grpc_cancel = cancel_token.clone();
        let grpc_event_bus = event_bus.clone();
        let grpc_channels = state.channels.clone();
        tokio::spawn(async move {
            use alia_proto::audio::server_audio_ingress_server::ServerAudioIngressServer;
            use alia_server::grpc::audio_ingress::ServerAudioIngressService;
            use tonic::transport::Server;

            tracing::info!(addr = %grpc_addr, "embedded audio ingress gRPC listening");
            if let Err(error) = Server::builder()
                .add_service(ServerAudioIngressServer::new(
                    ServerAudioIngressService::new(grpc_event_bus, grpc_channels, "embedded"),
                ))
                .serve_with_shutdown(grpc_addr, async move {
                    grpc_cancel.cancelled().await;
                })
                .await
            {
                tracing::error!(error = %error, "embedded audio ingress gRPC failed");
            }
        });
    }

    // Bind and serve
    let addr = format!("{}:{}", config.server.host, config.server.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .context(format!("failed to bind to {addr}"))?;
    tracing::info!("alia-server listening on {addr}");

    // Graceful shutdown
    let shutdown_signal = async move {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        let terminate = async {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("failed to install signal handler")
                .recv()
                .await;
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
        tracing::info!("shutdown signal received, starting graceful shutdown...");
        cancel_token.cancel();
    };

    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal)
        .await;

    if let Some(discovery) = discovery {
        discovery.shutdown();
    }

    serve_result?;

    // Stop channels and modules in reverse order
    state.channels.shutdown().await;
    state.modules.shutdown().await;
    tracing::info!("alia-server shutdown complete");

    Ok(())
}
