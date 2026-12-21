//! The Family Todo API server: configuration from the environment, connect, check the schema,
//! serve.

use std::net::SocketAddr;
use std::process::ExitCode;

use family_todo_api::{AppState, Config, app, connect, log_filter};

#[tokio::main]
async fn main() -> ExitCode {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::{Layer, fmt};
    let asked = std::env::var("RUST_LOG").ok();
    tracing_subscriber::registry()
        .with(fmt::layer().with_filter(log_filter(asked.as_deref())))
        .init();

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "invalid configuration");
            return ExitCode::FAILURE;
        }
    };
    if config.password_login == family_todo_api::config::PasswordLogin::All {
        tracing::warn!(
            "DEBUG=1 PASSWORD_LOGIN=all: every user with a password may log in with it. \
             For development and the demo only."
        );
    }
    let store = match connect(&config.database_url).await {
        Ok(store) => store,
        Err(error) => {
            tracing::error!(%error, "refusing to start");
            return ExitCode::FAILURE;
        }
    };
    let state = AppState::new(store, config);
    // a policy the models cannot be served under stops the service here, not each connection
    if let Err(error) = state.data.check_served(&family_todo_models::remote::Models) {
        tracing::error!(%error, "refusing to start: the data API's policy");
        return ExitCode::FAILURE;
    }
    let bind = state.config.bind;
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%error, %bind, "cannot listen");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(%bind, "listening");
    let service = app(state).into_make_service_with_connect_info::<SocketAddr>();
    if let Err(error) = axum::serve(listener, service)
        .with_graceful_shutdown(shutdown())
        .await
    {
        tracing::error!(%error, "server failed");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Ctrl-C, or SIGTERM (what a container runtime sends): stop accepting, finish what is running.
async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}
