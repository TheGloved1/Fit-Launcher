// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
pub mod utils;

pub mod bootstrap;
pub(crate) mod game_info;
pub(crate) mod image_colors;

use crate::bootstrap::{init_logging, start_app};
use tracing::warn;

pub use crate::game_info::*;
pub use crate::image_colors::*;
pub use crate::utils::*;

fn main() {
    // WebKitGTK's bundled ATK bridge can crash while registering with a host
    // accessibility bus on some Linux desktop sessions. AppImages bundle the
    // bridge, so let GTK use the host's accessibility configuration instead.
    if std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some() {
        unsafe { std::env::set_var("NO_AT_BRIDGE", "1") };
    }

    init_logging();

    if let Some(game_id) = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .windows(2)
        .find(|args| args[0] == "--launch-game")
        .map(|args| args[1].clone())
    {
        let exit_code = match launch_game_from_wrapper_sync(&game_id) {
            Ok(exit) if exit.success => exit.code.unwrap_or(0),
            Ok(exit) => exit.code.filter(|code| *code != 0).unwrap_or(1),
            Err(error) => {
                eprintln!("Failed to launch game from Steam wrapper: {error}");
                1
            }
        };
        std::process::exit(exit_code);
    }

    warn!("Starting application (bootstrap)");

    if let Err(e) = start_app() {
        eprintln!("Failed to start application: {:#?}", e);
    }
}

/// The Steam wrapper is a CLI-only path and runs before GTK is initialized.
/// Keep its short-lived Tokio runtime entirely outside the Tauri event loop.
fn launch_game_from_wrapper_sync(
    game_id: &str,
) -> Result<fit_launcher_runtime::ProcessExit, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Failed to create wrapper runtime: {error}"))?;

    let result = runtime.block_on(launch_game_from_wrapper(game_id));
    drop(runtime);
    result
}

async fn launch_game_from_wrapper(
    game_id: &str,
) -> Result<fit_launcher_runtime::ProcessExit, String> {
    let game = fit_launcher_library::get_downloaded_games()
        .await
        .into_iter()
        .find(|game| game.game_id == game_id)
        .ok_or_else(|| format!("No installed game found for ID {game_id}"))?;
    let manager = fit_launcher_runtime::RuntimeManager::default();
    let process = manager
        .launch(&game.launch_profile)
        .map_err(|error| error.to_string())?;
    manager
        .wait_for(process.pid)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Game process disappeared before it could be collected".to_string())
}
