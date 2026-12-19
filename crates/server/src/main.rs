use std::{
    error::Error,
    io::{IsTerminal, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, TcpStream},
    process::ExitCode,
    time::Duration,
};

use sublign::{composition, config::Config};
use tokio::{net::TcpListener, signal};
use tracing_subscriber::{filter::Targets, prelude::*};

fn main() -> ExitCode {
    let result = match std::env::args().nth(1).as_deref() {
        None => run(),
        Some("healthcheck") => check_health(),
        Some(_) => Err("usage: sublign [healthcheck]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sublign: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::from_environment()?;
    // Other crates stay at warnings, because some of them log addresses and
    // headers when asked for more, and those can hold keys.
    let filter = Targets::new()
        .with_default(tracing::Level::WARN)
        .with_target("sublign", config.log_level);
    // Colours only make sense in a terminal, not in the log of a container.
    let lines = tracing_subscriber::fmt::layer().with_ansi(std::io::stdout().is_terminal());
    tracing_subscriber::registry()
        .with(lines)
        .with(filter)
        .init();

    if config.access_token.is_none() {
        tracing::warn!("ACCESS_TOKEN is not set, so anyone who reaches this server can use it");
    }
    let (port, base_url) = (config.port, config.public_base_url.clone());
    let app = composition::build(config)?.router();
    let listener = listen(port).await?;
    tracing::info!(port, base_url, "listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(asked_to_stop())
        .await?;
    Ok(())
}

/// Takes IPv4 and IPv6, or only IPv4 where the system has no IPv6.
async fn listen(port: u16) -> std::io::Result<TcpListener> {
    match TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await,
    }
}

async fn asked_to_stop() {
    let interrupt = async {
        if signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("stopping");
}

/// Asks the running server how it is, for images that have no shell or curl.
fn check_health() -> Result<(), Box<dyn Error>> {
    let port = Config::from_environment()?.port;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let is_ok = answer
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200 "));
    if is_ok {
        Ok(())
    } else {
        Err("the server is not well".into())
    }
}
