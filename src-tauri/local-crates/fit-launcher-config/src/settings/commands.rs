use directories::BaseDirs;
use specta::specta;
use std::fs;
use std::path::PathBuf;
use tauri::async_runtime::spawn_blocking;
use tracing::error;
use tracing::info;

use crate::SettingsConfigurationError;
use crate::client::cookies;
use crate::client::cookies::Cookies;
use crate::client::dns::FitLauncherDnsConfig;

use super::creation::GamehubSettings;
use super::creation::InstallationSettings;

#[tauri::command(async)]
#[specta]
pub fn get_installation_settings() -> InstallationSettings {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("installation")
        .join("installation.json");

    let file_content = fs::read_to_string(&installation_file_path)
        .map_err(|err| {
            error!(
                "Error reading the file at {:?}: {:#?}",
                installation_file_path, err
            );
        })
        .unwrap_or("{}".to_string());

    serde_json::from_str::<InstallationSettings>(&file_content).unwrap_or_default()
}

#[tauri::command(async)]
#[specta]
pub fn get_gamehub_settings() -> GamehubSettings {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("gamehub")
        .join("gamehub.json");

    let file_content = fs::read_to_string(&installation_file_path)
        .map_err(|err| {
            error!(
                "Error reading the file at {:?}: {:#?}",
                installation_file_path, err
            );
        })
        .unwrap_or("{}".to_string());

    serde_json::from_str::<GamehubSettings>(&file_content).unwrap_or_default()
}

#[tauri::command(async)]
#[specta]
pub fn get_dns_settings() -> FitLauncherDnsConfig {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("dns")
        .join("dns.json");

    let file_content = fs::read_to_string(&installation_file_path)
        .map_err(|err| {
            error!(
                "Error reading the file at {:?}: {:#?}",
                installation_file_path, err
            );
        })
        .unwrap_or("{}".to_string());

    serde_json::from_str::<FitLauncherDnsConfig>(&file_content).unwrap_or_default()
}

#[tauri::command(async)]
#[specta]
pub fn get_installation_settings_path() -> PathBuf {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("installation")
        .join("installation.json")
}

#[tauri::command(async)]
#[specta]
pub fn get_gamehub_settings_path() -> PathBuf {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("gamehub")
        .join("gamehub.json")
}

#[tauri::command(async)]
#[specta]
pub fn get_dns_settings_path() -> PathBuf {
    let base_dirs = BaseDirs::new()
        .ok_or_else(|| error!("Failed to determine base directories"))
        .unwrap();

    base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("dns")
        .join("dns.json")
}

#[tauri::command(async)]
#[specta]
pub fn change_installation_settings(
    settings: InstallationSettings,
) -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("installation")
        .join("installation.json");

    let settings_json_string =
        serde_json::to_string_pretty(&settings).map_err(SettingsConfigurationError::from)?;

    fs::write(installation_file_path, settings_json_string)
        .map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn change_gamehub_settings(
    settings: GamehubSettings,
) -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("gamehub")
        .join("gamehub.json");

    let settings_json_string =
        serde_json::to_string_pretty(&settings).map_err(SettingsConfigurationError::from)?;

    fs::write(installation_file_path, settings_json_string)
        .map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn change_dns_settings(
    settings: FitLauncherDnsConfig,
) -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("dns")
        .join("dns.json");

    let settings_json_string =
        serde_json::to_string_pretty(&settings).map_err(SettingsConfigurationError::from)?;

    fs::write(installation_file_path, settings_json_string)
        .map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn reset_installation_settings() -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let installation_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("installation")
        .join("installation.json");

    let settings_json_string = serde_json::to_string_pretty(&InstallationSettings::default())
        .map_err(SettingsConfigurationError::from)?;

    fs::write(installation_file_path, settings_json_string)
        .map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn reset_gamehub_settings() -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let gamehub_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("gamehub")
        .join("gamehub.json");

    let settings_json_string = serde_json::to_string_pretty(&GamehubSettings::default())
        .map_err(SettingsConfigurationError::from)?;

    fs::write(gamehub_file_path, settings_json_string).map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn reset_dns_settings() -> Result<(), SettingsConfigurationError> {
    let base_dirs = BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Failed to determine base directories".to_string(),
    })?;
    let dns_file_path = base_dirs
        .config_dir()
        .join("fitlauncher")
        .join("fitgirlConfig")
        .join("settings")
        .join("dns")
        .join("dns.json");

    let settings_json_string = serde_json::to_string_pretty(&FitLauncherDnsConfig::default())
        .map_err(SettingsConfigurationError::from)?;

    fs::write(dns_file_path, settings_json_string).map_err(SettingsConfigurationError::from)?;
    Ok(())
}

#[tauri::command]
#[specta]
pub async fn clear_all_cache(app: tauri::AppHandle) -> Result<(), SettingsConfigurationError> {
    use tauri::Manager;

    let base_dirs = directories::BaseDirs::new().ok_or_else(|| SettingsConfigurationError {
        message: "Could not determine base directories".to_string(),
    })?;

    let local_config = base_dirs
        .config_local_dir()
        .join("fitlauncher")
        .join("torrentConfig");

    let persistence_session_path = local_config.join("session").join("data");
    let persistence_dht_path = local_config.join("dht").join("cache");

    // Remove torrent session data if it exists
    if persistence_session_path.exists() {
        tokio::fs::remove_dir_all(&persistence_session_path).await?;
        info!("Cleared torrent session data");
    }

    // Remove DHT cache if it exists
    if persistence_dht_path.exists() {
        tokio::fs::remove_dir_all(&persistence_dht_path).await?;
        info!("Cleared DHT cache");
    }

    _ = spawn_blocking({
        let handle = app.clone();
        move || {
            for webview in handle.webview_windows().values() {
                let _ = webview.clear_all_browsing_data();
            }
        }
    })
    .await;

    // Clear other cache stored in app cache directory
    if let Ok(cache_dir) = app.path().app_cache_dir() {
        if let Ok(mut entries) = tokio::fs::read_dir(&cache_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.is_file() {
                    let _ = tokio::fs::remove_file(&path).await;
                } else if path.is_dir() {
                    // skip image_cache & cache.sled, which results untracked cached files
                    // skip EBWebView, removing it will fail since webview2 process
                    if ["image_cache", "cache.sled", "EBWebView"]
                        .iter()
                        .any(|dirname| path.ends_with(dirname))
                    {
                        continue;
                    }
                    let _ = tokio::fs::remove_dir_all(&path).await;
                }
            }
        }
        info!("Cleared misc cache");
    }

    // Note: Game cache is now stored in SQLite database.
    // Use the clear_game_cache command from fit_launcher_scraping to clear it.

    Ok(())
}

/// json_path: path to a json file, in the form like:
///
/// ```json
/// [
///     {
///         "name": "xxx",
///         "value": "xxx"
///     },
///     {
///         "name": "xxx",
///         "value": "xxx"
///     }
/// ]
/// ```
///
/// Extra fields are allowed.
///
/// Also, to make effect, an restart is required.
#[tauri::command]
#[specta]
pub async fn import_cookies_file(json_path: String) -> Result<(), String> {
    let json = tokio::fs::read_to_string(json_path)
        .await
        .map_err(|e| e.to_string())?;
    // validate cookies format
    let cookies: cookies::Cookies = serde_json::from_str(&json).map_err(|e| e.to_string())?;

    import_cookies(cookies).await?;
    Ok(())
}

#[tauri::command]
#[specta]
pub async fn import_cookies(cookies: Cookies) -> Result<(), String> {
    tokio::fs::create_dir_all(cookies::Cookies::default_dir())
        .await
        .map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&cookies).map_err(|e| e.to_string())?;
    tokio::fs::write(cookies::Cookies::default_path(), &json)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(async)]
#[specta]
pub fn open_logs_directory() -> Result<(), String> {
    let path = directories::BaseDirs::new()
        .expect("Could not determine base directories")
        .config_dir()
        .join("fitlauncher")
        .join("logs");

    let child = std::process::Command::new(logs_opener())
        .arg(path)
        .spawn()
        .map_err(|error| {
            let message = format!("Failed to open logs directory: {error}");
            error!("{message}");
            message
        })?;
    info!("file explorer started with PID: {}", child.id());
    Ok(())
}

fn logs_opener() -> &'static str {
    if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

#[tauri::command(async)]
#[specta]
pub fn read_recent_log() -> Result<String, String> {
    let logs_dir = BaseDirs::new()
        .ok_or_else(|| "Could not determine base directories".to_string())?
        .config_dir()
        .join("fitlauncher")
        .join("logs");
    let path = fs::read_dir(&logs_dir)
        .map_err(|error| error.to_string())?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|extension| extension.to_str()) == Some("log")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("app-")))
            .then_some(path)
        })
        .max_by_key(|path| {
            fs::metadata(path)
                .and_then(|metadata| metadata.modified())
                .ok()
        })
        .ok_or_else(|| "No application session log exists yet".to_string())?;
    let content = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let start = content
        .char_indices()
        .rev()
        .nth(16_000)
        .map(|(index, _)| index)
        .unwrap_or(0);
    Ok(fit_launcher_runtime::redact_text(&content[start..]))
}

#[cfg(test)]
mod tests {
    use super::logs_opener;

    #[test]
    fn logs_opener_is_defined_for_the_current_platform() {
        assert!(!logs_opener().is_empty());
    }
}
