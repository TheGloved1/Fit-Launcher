#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs::{self},
    path::PathBuf,
};

use directories::BaseDirs;
use fit_launcher_runtime::{LaunchProfile, RuntimeKind, new_game_id};
use fit_launcher_scraping::structs::Game;
use specta::specta;
use tracing::{error, info};

use crate::{
    core_commands::{
        get_collection_list_path, get_downloaded_games_path, get_games_to_download_path,
    },
    legacy::{LegacyDownloadedGame, convert_legacy_downloads},
    structs::{DownloadedGame, ExecutableInfo, GameCollection},
};

/// Common executable names to exclude (installers, uninstallers, tools, etc.)
const EXCLUDED_EXE_NAMES: &[&str] = &[
    "unins",
    "uninst",
    "setup",
    "install",
    "update",
    "patch",
    "config",
    "launcher",
    "crash",
    "report",
    "vc_redist",
    "dxsetup",
    "dotnet",
    "redis",
    "7z",
    "winrar",
    "rar",
    "zip",
    "directx",
    "physx",
    "vcredist",
    "oalinst",
    "dxwebsetup",
    "unitycrash",
    "ue4prereq",
];

#[tauri::command]
#[specta]
pub async fn get_games_to_download() -> Vec<Game> {
    let path = get_games_to_download_path();

    let file_content = fs::read_to_string(&path)
        .map_err(|err| {
            error!("Error reading the file at {:?}: {:#?}", path, err);
        })
        .unwrap_or("{}".to_string());

    serde_json::from_str::<Vec<Game>>(&file_content).unwrap_or_default()
}

#[tauri::command]
#[specta]
pub async fn get_downloaded_games() -> Vec<DownloadedGame> {
    let path = get_downloaded_games_path();

    let file_content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) => {
            error!("Error reading the file at {:?}: {:#?}", path, err);
            return vec![];
        }
    };

    // Try modern format first
    if let Ok(games) = serde_json::from_str::<Vec<DownloadedGame>>(&file_content) {
        return normalize_games(games);
    }

    // Fallback to legacy
    if let Ok(legacy_games) = serde_json::from_str::<Vec<LegacyDownloadedGame>>(&file_content) {
        return convert_legacy_downloads(legacy_games);
    }

    error!("Failed to parse downloaded games in any known format");
    vec![]
}

fn normalize_games(mut games: Vec<DownloadedGame>) -> Vec<DownloadedGame> {
    let mut changed = false;
    for game in &mut games {
        if game.game_id.is_empty() {
            game.game_id = new_game_id();
            changed = true;
        }
        if game.launch_profile.executable_path.is_empty()
            && !game.executable_info.executable_path.is_empty()
        {
            game.launch_profile.executable_path = game.executable_info.executable_path.clone();
            game.launch_profile.working_directory =
                PathBuf::from(&game.executable_info.executable_path)
                    .parent()
                    .map(|path| path.to_string_lossy().into_owned());
            game.launch_profile.runtime = if cfg!(target_os = "windows")
                || !game
                    .executable_info
                    .executable_path
                    .to_lowercase()
                    .ends_with(".exe")
            {
                RuntimeKind::Native
            } else {
                RuntimeKind::Wine
            };
            changed = true;
        }
    }

    if changed {
        let path = get_downloaded_games_path();
        if let Ok(json) = serde_json::to_string_pretty(&games) {
            let _ = fs::write(path, json);
        }
    }
    games
}

fn apply_default_runtime(game: &mut DownloadedGame) -> Result<(), String> {
    // A non-Native profile is an explicit per-game choice. Only replace the
    // placeholder profile produced for a newly registered game.
    if game.launch_profile.runtime != RuntimeKind::Native
        || game.launch_profile.runtime_path.is_some()
    {
        return Ok(());
    }

    let settings = fit_launcher_config::commands::get_installation_settings();
    let configured_kind = settings
        .default_runtime
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty() && *kind != "Native");
    let Some(kind) = configured_kind else {
        return Ok(());
    };

    let runtime = match kind {
        "Wine" => RuntimeKind::Wine,
        "Proton" => RuntimeKind::Proton,
        "Umu" => RuntimeKind::Umu,
        "Custom" => RuntimeKind::Custom,
        unsupported => return Err(format!("Unsupported default runtime: {unsupported}")),
    };
    let runtime_path = settings
        .default_runtime_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            format!("Default {kind} runtime has no executable path; choose it again in Settings")
        })?;
    if !runtime_path.is_file() {
        return Err(format!(
            "Configured default runtime was not found: {}",
            runtime_path.display()
        ));
    }

    let prefix_path = fit_launcher_runtime::default_prefix_path(&game.game_id)
        .ok_or_else(|| "Unable to determine the default runtime prefix path".to_string())?;
    fit_launcher_runtime::initialize_prefix(&prefix_path)
        .map_err(|error| format!("Unable to initialize runtime prefix: {error}"))?;

    game.launch_profile.runtime = runtime;
    game.launch_profile.runtime_path = Some(runtime_path.to_string_lossy().into_owned());
    game.launch_profile.prefix_path = Some(prefix_path.to_string_lossy().into_owned());
    Ok(())
}

#[tauri::command]
#[specta]
pub async fn get_collection_list() -> Vec<GameCollection> {
    let path = get_collection_list_path();

    let mut collections = Vec::new();

    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(err) => {
            error!("Error reading collection folder: {:?}", err);
            return vec![];
        }
    };

    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let file_name = path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("Unnamed")
                .to_string();

            match fs::read_to_string(&path) {
                Ok(content) => match serde_json::from_str::<Vec<Game>>(&content) {
                    Ok(games_list) => collections.push(GameCollection {
                        name: file_name,
                        games_list,
                    }),
                    Err(err) => {
                        error!("Failed to parse {}: {:?}", file_name, err);
                        _ = std::fs::write(&path, "[]");
                    }
                },
                Err(err) => {
                    error!("Failed to read file {}: {:?}", file_name, err);
                }
            }
        }
    }

    collections
}

#[tauri::command]
#[specta]
pub async fn add_downloaded_game(mut game: DownloadedGame) -> Result<String, String> {
    let path = get_downloaded_games_path();

    let mut games = get_downloaded_games().await;

    let already_exists = games.iter().any(|g| g.title == game.title);
    if already_exists {
        return Err("Game already exists in downloaded list".into());
    }

    if game.game_id.is_empty() {
        game.game_id = new_game_id();
    }
    if game.launch_profile.game_id.is_none() {
        game.launch_profile.game_id = Some(game.game_id.clone());
    }
    if game.launch_profile.executable_path.is_empty()
        && !game.executable_info.executable_path.is_empty()
    {
        game.launch_profile = LaunchProfile {
            game_id: Some(game.game_id.clone()),
            executable_path: game.executable_info.executable_path.clone(),
            working_directory: PathBuf::from(&game.executable_info.executable_path)
                .parent()
                .map(|path| path.to_string_lossy().into_owned()),
            runtime: if cfg!(target_os = "windows") {
                RuntimeKind::Native
            } else if game
                .executable_info
                .executable_path
                .to_lowercase()
                .ends_with(".exe")
            {
                RuntimeKind::Wine
            } else {
                RuntimeKind::Native
            },
            ..Default::default()
        };
    }

    apply_default_runtime(&mut game)?;

    let game_id = game.game_id.clone();
    games.push(game);

    std::fs::write(&path, serde_json::to_string_pretty(&games).unwrap())
        .map_err(|e| e.to_string())?;

    Ok(game_id)
}

#[tauri::command]
#[specta]
pub async fn update_downloaded_game_launch_profile(
    game_id: String,
    mut profile: LaunchProfile,
) -> Result<(), String> {
    let path = get_downloaded_games_path();
    let mut games = get_downloaded_games().await;
    let game = games
        .iter_mut()
        .find(|game| game.game_id == game_id)
        .ok_or_else(|| format!("Downloaded game not found: {game_id}"))?;
    profile.game_id = Some(game_id);
    game.launch_profile = profile;
    fs::write(
        path,
        serde_json::to_string_pretty(&games).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

#[tauri::command]
#[specta]
pub async fn get_downloaded_game(game_href: String) -> Result<Option<DownloadedGame>, String> {
    let games = get_downloaded_games().await;

    let res_game = games.iter().find(|g| g.href == game_href);
    if let Some(game) = res_game {
        Ok(Some(game.clone()))
    } else {
        Ok(None)
    }
}

#[tauri::command]
#[specta]
pub async fn remove_downloaded_game(game_title: String) -> Result<(), String> {
    let path = get_downloaded_games_path();

    let file_content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut games: Vec<DownloadedGame> = serde_json::from_str(&file_content).unwrap_or_default();
    let original_len = games.len();
    games.retain(|game| game.title != game_title);

    if games.len() == original_len {
        return Err("Game not found in downloaded list".into());
    }

    fs::write(&path, serde_json::to_string_pretty(&games).unwrap()).map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn remove_game_to_download(game_title: String) -> Result<(), String> {
    let path = get_games_to_download_path();

    let file_content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut games: Vec<Game> = serde_json::from_str(&file_content)
        .inspect_err(|_| {
            _ = std::fs::write(&path, "[]");
        })
        .unwrap_or_default();
    let original_len = games.len();
    games.retain(|game| game.title != game_title);

    if games.len() == original_len {
        return Err("Game not found in games_to_download".into());
    }

    fs::write(&path, serde_json::to_string_pretty(&games).unwrap()).map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn remove_game_from_collection(
    game_title: String,
    collection_name: String,
) -> Result<(), String> {
    let path = get_collection_list_path().join(format!("{collection_name}.json"));

    let file_content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut games: Vec<Game> = serde_json::from_str(&file_content).unwrap_or_default();
    let original_len = games.len();
    games.retain(|game| game.title != game_title);

    if games.len() == original_len {
        return Err("Game not found in collection".into());
    }

    fs::write(&path, serde_json::to_string_pretty(&games).unwrap()).map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn remove_collection(collection_name: String) -> Result<(), String> {
    let path = get_collection_list_path().join(format!("{collection_name}.json"));

    if !path.exists() {
        return Err(format!("Collection '{collection_name}' does not exist"));
    }

    fs::remove_file(&path)
        .map_err(|err| format!("Failed to remove collection '{collection_name}': {err}"))?;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn update_downloaded_game_executable_info(
    game_title: String,
    executable_info: ExecutableInfo,
) -> Result<(), String> {
    let mut games = get_downloaded_games().await;
    let path = get_downloaded_games_path();

    println!("Looking for: {game_title}");
    for game in &games {
        println!("Found: {}", game.title);
    }

    let Some(target_game) = games
        .iter_mut()
        .find(|game| game.title.to_lowercase() == game_title.to_lowercase())
    else {
        return Err(format!("Game '{game_title}' not found"));
    };

    target_game.executable_info = executable_info;
    target_game.launch_profile.executable_path =
        target_game.executable_info.executable_path.clone();
    if target_game.launch_profile.working_directory.is_none() {
        target_game.launch_profile.working_directory =
            PathBuf::from(&target_game.executable_info.executable_path)
                .parent()
                .map(|path| path.to_string_lossy().into_owned());
    }

    fs::write(&path, serde_json::to_string_pretty(&games).unwrap()).map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
#[specta]
pub fn transform_legacy_download(legacy_items: Vec<LegacyDownloadedGame>) -> Vec<DownloadedGame> {
    convert_legacy_downloads(legacy_items)
}

#[tauri::command]
#[specta]
pub async fn add_game_to_collection(collection_name: String, game: Game) -> Result<(), String> {
    let path = get_collection_list_path().join(format!("{collection_name}.json"));
    println!("Path is : {} !", path.to_str().unwrap());
    // Ensure directory exists
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create directories: {e}"))?;
    }

    let mut games: Vec<Game> = if path.exists() {
        let file_content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        serde_json::from_str(&file_content).unwrap_or_default()
    } else {
        vec![]
    };

    let is_duplicate = games.iter().any(|g| g.title == game.title);

    if is_duplicate {
        return Err(format!(
            "Game '{}' already exists in collection '{}'",
            game.title, collection_name
        ));
    }

    games.push(game);
    println!("Okiee done !");

    fs::write(&path, serde_json::to_string_pretty(&games).unwrap())
        .map_err(|e| format!("Failed to write collection file: {e}"))?;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn create_collection(
    collection_name: String,
    games: Option<Vec<Game>>,
) -> Result<(), String> {
    let base_dirs = BaseDirs::new().ok_or("Failed to get base directories")?;

    let path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("library")
        .join("collections")
        .join(format!("{collection_name}.json"));

    if path.exists() {
        return Err(format!("Collection '{collection_name}' already exists"));
    }

    // Ensure parent directory exists
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create directories: {e}"))?;
    }

    let game_list = games.unwrap_or_default();

    fs::write(&path, serde_json::to_string_pretty(&game_list).unwrap())
        .map_err(|e| format!("Failed to write collection file: {e}"))?;

    Ok(())
}

/// Finds the most likely game executable in a folder.
/// Excludes common non-game executables like installers, uninstallers, and tools.
/// Returns the path to the best candidate executable, or None if not found.
#[tauri::command(async)]
#[specta]
pub fn find_game_executable(folder_path: String) -> Option<String> {
    let folder = PathBuf::from(&folder_path);
    if !folder.exists() || !folder.is_dir() {
        return None;
    }

    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();

    // Recursively find Windows executables and executable-bit native binaries.
    fn collect_executables(dir: &PathBuf, candidates: &mut Vec<(PathBuf, u64)>, depth: u32) {
        if depth > 3 {
            return;
        }

        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_executables(&path, candidates, depth + 1);
                continue;
            }

            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            let is_windows_executable = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
            #[cfg(unix)]
            let is_native_executable = meta.permissions().mode() & 0o111 != 0;
            #[cfg(not(unix))]
            let is_native_executable = false;
            if is_windows_executable || is_native_executable {
                candidates.push((path, meta.len()));
            }
        }
    }

    collect_executables(&folder, &mut candidates, 0);

    // Filter out excluded executables
    candidates.retain(|(path, _)| {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        !EXCLUDED_EXE_NAMES
            .iter()
            .any(|excluded| name.contains(excluded))
    });

    if candidates.is_empty() {
        return None;
    }

    // Sort by size (larger files are more likely to be the main game exe)
    candidates.sort_by_key(|c| std::cmp::Reverse(c.1));

    // Return the largest exe that's not suspiciously small (< 1MB might be a launcher stub)
    for (path, size) in &candidates {
        if *size > 1_000_000 {
            // > 1MB
            info!("Found game executable: {:?} ({} bytes)", path, size);
            return path.to_str().map(|s| s.to_string());
        }
    }

    // If all are small, just return the largest one
    candidates
        .first()
        .and_then(|(path, _)| path.to_str().map(|s| s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn native_executable_discovery_finds_extensionless_binary() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-native-executable-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create native executable test root");
        let executable = root.join("game.x86_64");
        fs::write(&executable, b"native game").expect("create native executable");
        let mut permissions = fs::metadata(&executable)
            .expect("native executable metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).expect("mark native executable");

        assert_eq!(
            find_game_executable(root.display().to_string()),
            Some(executable.display().to_string())
        );
        let _ = fs::remove_dir_all(root);
    }
}
