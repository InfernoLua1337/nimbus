//! Standalone binary entry point for Nimbus Server (`rc-jam-server`).

use std::process::ExitCode;

use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use rc_jam_server::state::{DEFAULT_ROOM_TTL, HubState};
use rc_jam_server::{build_router, spawn_reaper};

const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8787";

#[tokio::main]
async fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("rc_jam_server=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let bind_addr =
        std::env::var("NIMBUS_SERVER_BIND").unwrap_or_else(|_| DEFAULT_BIND_ADDR.to_string());

    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(listener) => listener,
        Err(err) => {
            tracing::error!(bind_addr = %bind_addr, error = %err, "failed to bind TCP listener");
            return ExitCode::FAILURE;
        }
    };

    let hub = HubState::new_shared();
    let reaper = spawn_reaper(hub.clone(), DEFAULT_ROOM_TTL);
    let app = build_router(hub);

    tracing::info!(bind_addr = %bind_addr, "nimbus-server listening");

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    reaper.abort();

    match result {
        Ok(()) => {
            tracing::info!("nimbus-server shut down cleanly");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %err, "server exited with error");
            ExitCode::FAILURE
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to listen for Ctrl+C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {
            tracing::info!("received Ctrl+C, starting graceful shutdown");
        }
        () = terminate => {
            tracing::info!("received SIGTERM, starting graceful shutdown");
        }
    }
}
