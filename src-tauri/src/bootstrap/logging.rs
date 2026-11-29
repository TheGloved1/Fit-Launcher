use chrono::Local;
use std::{
    fs::{self, OpenOptions},
    path::Path,
    sync::OnceLock,
    time::{Duration, SystemTime},
};
use tracing::info;
use tracing_subscriber::{EnvFilter, prelude::*};

static LOG_GUARD: OnceLock<tracing_appender::non_blocking::WorkerGuard> = OnceLock::new();

const LOG_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_LOG_BYTES: u64 = 100 * 1024 * 1024;

pub fn init_logging() {
    let logs_dir = directories::BaseDirs::new()
        .expect("Could not determine base directories")
        .config_dir()
        .join("fitlauncher")
        .join("logs");

    let settings_dir = directories::BaseDirs::new()
        .expect("Could not determine base directories")
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig");

    if let Err(e) = fs::create_dir_all(&logs_dir) {
        eprintln!("Failed to create logs dir {:?}: {:?}", logs_dir, e);
    }
    if let Err(e) = fs::create_dir_all(&settings_dir) {
        eprintln!("Failed to create settings dir {:?}: {:?}", settings_dir, e);
    }

    cleanup_old_logs(&logs_dir);

    let session_path = logs_dir.join(format!(
        "app-{}-{}.log",
        Local::now().format("%Y%m%d-%H%M%S%3f"),
        std::process::id()
    ));
    let session_file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&session_path)
        .expect("Failed to create session log file");
    let (file_writer, guard) = tracing_appender::non_blocking(session_file);
    LOG_GUARD.set(guard).unwrap();

    // Filter to reduce spam from aria2_ws websocket reconnection attempts
    let env_filter = std::env::var("RUST_LOG").ok();
    let filter = match env_filter {
        Some(env) if !env.is_empty() => EnvFilter::new(env),
        _ => EnvFilter::new("info,aria2_ws=warn"),
    };

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file_writer)
                .with_ansi(false),
        )
        .with(filter)
        .try_init()
        .unwrap_or_else(|_| {
            eprintln!("Global tracing subscriber already set");
        });

    info!(
        "Logging initialized, session_log: {}, logs_dir: {}",
        session_path.display(),
        logs_dir.display()
    );
    info!("init_logging complete");
}

fn cleanup_old_logs(logs_dir: &Path) {
    let now = SystemTime::now();
    let mut files = Vec::new();

    let Ok(entries) = fs::read_dir(logs_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("log") {
            continue;
        }

        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata.modified().unwrap_or(now);
        let age = now.duration_since(modified).unwrap_or_default();
        if age > LOG_RETENTION {
            if let Err(error) = fs::remove_file(&path) {
                eprintln!("Failed to remove expired log {}: {error}", path.display());
            }
            continue;
        }
        files.push((path, modified, metadata.len()));
    }

    let mut total_bytes: u64 = files.iter().map(|(_, _, size)| *size).sum();
    files.sort_by_key(|(_, modified, _)| *modified);
    for (path, _, size) in files {
        if total_bytes <= MAX_LOG_BYTES {
            break;
        }
        if let Err(error) = fs::remove_file(&path) {
            eprintln!("Failed to remove oversized log {}: {error}", path.display());
        } else {
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
}
