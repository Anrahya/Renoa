use std::{env, io, net::Ipv4Addr, path::PathBuf};

use renoa_control::{AndroidApps, Coordinator, PushSettings};
use serde::Serialize;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::write_json;

/// Optional JSON file naming the Android apps whose passkey assertions the
/// coordinator accepts and whose asset links it serves.
const ANDROID_APPS_FILE_VARIABLE: &str = "RENOA_ANDROID_APPS_FILE";
const MAX_ANDROID_APPS_FILE_BYTES: u64 = 16 * 1024;
/// Optional Google service-account key that sends push wakes. Unset means
/// push is off; a set but unusable file stops `serve` at startup.
const FCM_SERVICE_ACCOUNT_FILE_VARIABLE: &str = "RENOA_FCM_SERVICE_ACCOUNT_FILE";

#[derive(Serialize)]
struct Ready {
    endpoint: String,
}

pub(super) async fn run(
    database: PathBuf,
    port: u16,
    passkey_rp_id: &str,
    passkey_origin: &str,
    control_room: Option<&std::path::Path>,
) -> Result<(), String> {
    let android_apps = load_android_apps()?;
    let mut coordinator =
        Coordinator::open_with_android_apps(database, passkey_rp_id, passkey_origin, android_apps)
            .map_err(|error| error.to_string())?;
    if let Some(path) = env::var_os(FCM_SERVICE_ACCOUNT_FILE_VARIABLE) {
        let settings = PushSettings::from_service_account_file(PathBuf::from(path))
            .map_err(|error| format!("{FCM_SERVICE_ACCOUNT_FILE_VARIABLE} {error}"))?;
        coordinator = coordinator.with_push(settings);
    }
    if let Some(directory) = control_room {
        coordinator = coordinator
            .with_control_room(directory)
            .map_err(|error| error.to_string())?;
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|error| format!("failed to bind loopback port {port}: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("failed to read listener address: {error}"))?;
    // Register before readiness: a supervisor may terminate us immediately after it.
    let signal =
        shutdown_signal().map_err(|error| format!("failed to listen for shutdown: {error}"))?;
    write_json(&Ready {
        endpoint: format!("ws://{address}/connect"),
    })?;

    let shutdown = CancellationToken::new();
    let server = coordinator.serve(listener, shutdown.clone());
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result.map_err(|error| error.to_string()),
        result = signal => {
            result.map_err(|error| format!("failed to listen for shutdown: {error}"))?;
            shutdown.cancel();
            server.await.map_err(|error| error.to_string())
        }
    }
}

/// Unset means no Android app is trusted. A set but unusable file stops
/// `serve` at startup rather than at the first sign-in.
fn load_android_apps() -> Result<AndroidApps, String> {
    let Some(path) = env::var_os(ANDROID_APPS_FILE_VARIABLE) else {
        return Ok(AndroidApps::default());
    };
    let path = PathBuf::from(path);
    let shown = path.display();
    let metadata = std::fs::metadata(&path)
        .map_err(|error| format!("{ANDROID_APPS_FILE_VARIABLE} {shown}: {error}"))?;
    if !metadata.is_file() || metadata.len() > MAX_ANDROID_APPS_FILE_BYTES {
        return Err(format!(
            "{ANDROID_APPS_FILE_VARIABLE} {shown} must be a regular file of at most \
             {MAX_ANDROID_APPS_FILE_BYTES} bytes"
        ));
    }
    let json = std::fs::read_to_string(&path)
        .map_err(|error| format!("{ANDROID_APPS_FILE_VARIABLE} {shown}: {error}"))?;
    AndroidApps::from_json(&json).map_err(|error| format!("{shown}: {error}"))
}

#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl std::future::Future<Output = io::Result<()>>> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => Ok(()),
            _ = terminate.recv() => Ok(()),
        }
    })
}

#[cfg(not(unix))]
fn shutdown_signal() -> io::Result<impl std::future::Future<Output = io::Result<()>>> {
    Ok(tokio::signal::ctrl_c())
}
