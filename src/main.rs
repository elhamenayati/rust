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

/// A to-do list. On a QloudOS server, people sign in and have a list each. Anywhere else
/// there is no login, and only this computer can reach it.
#[derive(Parser)]
struct Args {
    /// Port to listen on
    #[arg(long, env, default_value_t = 8080)]
    port: u16,

    /// SQLite database file, created if missing [default: /data/todos.db on QloudOS, otherwise todos.db]
    #[arg(long)]
    db: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();
    // Needs no option, since a QloudOS server may start this program without any.
    let on_qloudos =
        std::env::vars_os().any(|(name, _)| name.as_encoded_bytes().starts_with(b"QLOUDOS_"));

    let sign_in = if on_qloudos {
        let config = Config::from_env(|name| std::env::var(name).ok())
            .map_err(|problems| format!("QloudOS settings: {problems}"))?;
        Some(SignIn::new(config))
    } else {
        None
    };
    // Everyone who can connect without a login shares one list, so only this
    // computer may. The second address is for systems without IPv6.
    let addresses: &[SocketAddr] = if on_qloudos {
        &[(Ipv6Addr::UNSPECIFIED, args.port).into(), (Ipv4Addr::UNSPECIFIED, args.port).into()]
    } else {
        &[(Ipv4Addr::LOCALHOST, args.port).into()]
    };

    // A hosted app can only write to /data.
    let db = args.db.unwrap_or(if on_qloudos { "/data/todos.db" } else { "todos.db" }.into());
    let store = Store::open(&db).map_err(|error| format!("database {}: {error}", db.display()))?;
    let listener = TcpListener::bind(addresses)
        .await
        .map_err(|error| format!("port {}: {error}", args.port))?;
    eprintln!(
        "{} listens on http://{} and keeps to-dos in {}",
        std::env::args().next().unwrap_or_default(),
        listener.local_addr()?,
        db.display()
    );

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
