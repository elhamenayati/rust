//! The to-do server: a JSON API, sign-in with QloudOS and the page itself.

mod app;
mod config;
mod sign_in;
mod store;

use std::error::Error;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;

use clap::Parser;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};

use crate::config::Config;
use crate::sign_in::SignIn;
use crate::store::Store;

/// A to-do list. Without --qloudos there is no login, and only this computer can reach it.
#[derive(Parser)]
struct Args {
    /// Port to listen on
    #[arg(long, default_value_t = 8080)]
    port: u16,

    /// SQLite database file, created if missing
    #[arg(long, default_value = "todos.db")]
    db: PathBuf,

    /// Sign people in with QloudOS and give each their own list
    #[arg(long)]
    qloudos: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();

    let sign_in = if args.qloudos {
        let config = Config::from_env(|name| std::env::var(name).ok())
            .map_err(|problems| format!("QloudOS settings: {problems}"))?;
        Some(SignIn::new(config))
    } else {
        None
    };
    // Everyone who can connect without a login shares one list, so only this
    // computer may. The second address is for systems without IPv6.
    let addresses: &[SocketAddr] = if args.qloudos {
        &[(Ipv6Addr::UNSPECIFIED, args.port).into(), (Ipv4Addr::UNSPECIFIED, args.port).into()]
    } else {
        &[(Ipv4Addr::LOCALHOST, args.port).into()]
    };

    let store = Store::open(&args.db)
        .map_err(|error| format!("database {}: {error}", args.db.display()))?;
    let listener = TcpListener::bind(addresses)
        .await
        .map_err(|error| format!("port {}: {error}", args.port))?;
    eprintln!("Listening on http://{}", listener.local_addr()?);

    axum::serve(listener, app::router(store, sign_in))
        .with_graceful_shutdown(stop_signal()?)
        .await?;
    Ok(())
}

/// Resolves on Ctrl+C, or when the server that hosts the app stops it.
fn stop_signal() -> std::io::Result<impl Future<Output = ()>> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}
