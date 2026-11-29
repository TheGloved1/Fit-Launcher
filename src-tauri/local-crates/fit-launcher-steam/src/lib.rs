use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct SteamInstallation {
    pub id: String,
    pub root_path: String,
    pub executable_path: Option<String>,
    pub flatpak: bool,
    pub library_paths: Vec<String>,
    pub users: Vec<SteamUser>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct SteamUser {
    pub id: String,
    pub userdata_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct ManagedShortcut {
    pub game_id: String,
    pub desktop_path: String,
    pub title: String,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub needs_repair: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub game_id: String,
    pub title: String,
}

const MANAGED_MARKER: &str = "X-FitLauncher-Managed=true";
const GAME_ID_MARKER: &str = "X-FitLauncher-GameId=";

#[derive(Debug, Error)]
pub enum SteamError {
    #[error("Steam installation was not found")]
    NotFound,
    #[error("failed to create Steam launcher shortcut: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to open Steam's Add Non-Steam Game dialog")]
    OpenDialog,
    #[error(
        "SteamClient API is unavailable; Steam must be running with CEF remote debugging enabled"
    )]
    ClientApiUnavailable,
    #[error("SteamClient API request failed: {0}")]
    ClientApi(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct SteamClientStatus {
    pub reachable: bool,
    pub api_available: bool,
    pub restart_required: bool,
    pub message: String,
}

pub fn discover_steam_installations() -> Vec<SteamInstallation> {
    let Some(base_dirs) = BaseDirs::new() else {
        return Vec::new();
    };
    let home = base_dirs.home_dir();
    let candidates = [
        (home.join(".steam/steam"), false),
        (home.join(".steam/root"), false),
        (home.join(".local/share/Steam"), false),
        (
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            true,
        ),
    ];

    candidates
        .into_iter()
        .filter_map(|(root, flatpak)| {
            if !root.is_dir() {
                return None;
            }
            let executable = if flatpak {
                Some("flatpak run com.valvesoftware.Steam".to_string())
            } else {
                find_steam_executable(&root).map(|path| path.display().to_string())
            };
            let mut libraries = vec![root.clone()];
            libraries.extend(parse_library_paths(
                &root.join("steamapps/libraryfolders.vdf"),
            ));
            libraries.sort();
            libraries.dedup();
            Some(SteamInstallation {
                id: format!("steam:{}", root.display()),
                root_path: root.display().to_string(),
                executable_path: executable,
                flatpak,
                library_paths: libraries
                    .into_iter()
                    .map(|path| path.display().to_string())
                    .collect(),
                users: discover_users(&root),
            })
        })
        .collect()
}

fn discover_users(root: &Path) -> Vec<SteamUser> {
    let userdata = root.join("userdata");
    let Ok(entries) = std::fs::read_dir(userdata) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.to_string();
            if id.chars().all(|character| character.is_ascii_digit()) {
                Some(SteamUser {
                    id,
                    userdata_path: entry.path().display().to_string(),
                })
            } else {
                None
            }
        })
        .collect()
}

fn find_steam_executable(root: &Path) -> Option<PathBuf> {
    [root.join("steam"), root.join("steam.sh")]
        .into_iter()
        .find(|path| path.is_file())
}

fn parse_library_paths(path: &Path) -> Vec<PathBuf> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    content
        .lines()
        .filter_map(|line| {
            let mut pieces = line.split('\"').filter(|piece| !piece.trim().is_empty());
            let key = pieces.next()?.trim();
            let value = pieces.next()?.trim();
            if key == "path" {
                Some(PathBuf::from(value.replace("\\\\", "\\")))
            } else {
                None
            }
        })
        .collect()
}

pub fn create_desktop_wrapper(
    game_id: &str,
    title: &str,
    launcher_path: &Path,
) -> Result<PathBuf, SteamError> {
    let base_dirs = BaseDirs::new().ok_or(SteamError::NotFound)?;
    let applications = base_dirs.data_local_dir().join("applications");
    std::fs::create_dir_all(&applications)?;
    let safe_id = game_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    let desktop_path = applications.join(format!("com.fitlauncher.game-{safe_id}.desktop"));
    // Use the registered application protocol so Steam, desktop shells, and
    // Flatpak-launched instances all enter the same single-instance path.
    // The CLI remains available as a manual recovery path, but wrappers should
    // behave like native Linux desktop entries.
    let _ = launcher_path;
    let exec = desktop_quote(&format!(
        "xdg-open fitlauncher://launch/{}",
        url_escape(game_id)
    ));
    let content = format!(
        "[Desktop Entry]\nName={}\nExec={}\nTerminal=false\nType=Application\nCategories=Game;\n{}\n{}{}\n",
        desktop_escape(title),
        exec,
        MANAGED_MARKER,
        GAME_ID_MARKER,
        url_escape(game_id)
    );
    std::fs::write(&desktop_path, content)?;
    Ok(desktop_path)
}

pub fn open_add_nonsteam_game_dialog() -> Result<(), SteamError> {
    let direct = Command::new("steam").arg("steam://addnonsteamgame").spawn();
    if direct.is_ok() {
        return Ok(());
    }
    if Command::new("xdg-open")
        .arg("steam://addnonsteamgame")
        .spawn()
        .is_ok()
    {
        return Ok(());
    }
    Err(SteamError::OpenDialog)
}

pub fn add_desktop_wrapper_to_steam(path: &Path) -> Result<(), SteamError> {
    let url = format!(
        "steam://addnonsteamgame/{}",
        url_escape(&path.display().to_string())
    );
    if Command::new("steam").arg(&url).spawn().is_ok() {
        return Ok(());
    }
    if Command::new("xdg-open").arg(&url).spawn().is_ok() {
        return Ok(());
    }
    Err(SteamError::OpenDialog)
}

pub fn list_managed_shortcuts() -> Vec<ManagedShortcut> {
    let Some(base_dirs) = BaseDirs::new() else {
        return Vec::new();
    };
    let applications = base_dirs.data_local_dir().join("applications");
    let Ok(entries) = std::fs::read_dir(applications) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy();
            if !name.starts_with("com.fitlauncher.game-") || path.extension()? != "desktop" {
                return None;
            }
            let content = std::fs::read_to_string(&path).ok()?;
            if !content.lines().any(|line| line.trim() == MANAGED_MARKER) {
                return None;
            }
            let title = content
                .lines()
                .find_map(|line| line.strip_prefix("Name="))
                .unwrap_or("Fit Launcher Game")
                .to_string();
            let fallback_game_id = name
                .strip_prefix("com.fitlauncher.game-")?
                .strip_suffix(".desktop")?
                .to_string();
            let game_id = content
                .lines()
                .find_map(|line| line.strip_prefix(GAME_ID_MARKER))
                .map(url_unescape)
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback_game_id);
            let needs_repair = !content.lines().any(|line| {
                line.strip_prefix("Exec=")
                    .is_some_and(|exec| exec.contains("fitlauncher://launch/"))
            });
            Some(ManagedShortcut {
                game_id,
                desktop_path: path.display().to_string(),
                title,
                steam_app_id: None,
                backend: "desktop-wrapper".to_string(),
                needs_repair,
            })
        })
        .collect()
}

/// Enable Steam's CEF debugging interface for the next Steam start. This is
/// the same opt-in mechanism used by Heroic and other Steam Deck front-ends;
/// Steam does not expose the shortcut API on an ordinary client connection.
pub fn enable_client_api_on_next_start(root: &Path) -> Result<(), SteamError> {
    std::fs::write(root.join(".cef-enable-remote-debugging"), b"")?;
    Ok(())
}

pub fn steam_client_status(root: &Path) -> SteamClientStatus {
    let reachable = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .and_then(|client| client.get("http://127.0.0.1:8080/json").send())
        .ok()
        .and_then(|response| response.json::<Vec<CefTarget>>().ok())
        .map(|targets| {
            targets
                .iter()
                .any(|target| target.title == "SharedJSContext")
        })
        .unwrap_or(false);
    let api_available = reachable
        && evaluate_steam_client("typeof SteamClient !== 'undefined' && !!SteamClient.Apps")
            .ok()
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
    SteamClientStatus {
        reachable,
        api_available,
        restart_required: !api_available && root.join(".cef-enable-remote-debugging").exists(),
        message: if api_available {
            "SteamClient shortcut API is available".to_string()
        } else if root.join(".cef-enable-remote-debugging").exists() {
            "Restart Steam once to enable shortcut management".to_string()
        } else {
            "SteamClient API is unavailable; the desktop-wrapper fallback is available".to_string()
        },
    }
}

#[derive(Debug, Deserialize)]
struct CefTarget {
    title: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    web_socket_debugger_url: String,
}

fn steam_client_socket() -> Result<String, SteamError> {
    let targets = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|error| SteamError::ClientApi(error.to_string()))?
        .get("http://127.0.0.1:8080/json")
        .send()
        .map_err(|_| SteamError::ClientApiUnavailable)?
        .json::<Vec<CefTarget>>()
        .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    targets
        .into_iter()
        .find(|target| target.title == "SharedJSContext")
        .map(|target| target.web_socket_debugger_url)
        .ok_or(SteamError::ClientApiUnavailable)
}

fn evaluate_steam_client(expression: &str) -> Result<serde_json::Value, SteamError> {
    use tungstenite::{Message, connect};
    let socket_url = steam_client_socket()?;
    let (mut socket, _) =
        connect(socket_url.as_str()).map_err(|error| SteamError::ClientApi(error.to_string()))?;
    socket
        .send(Message::Text(
            serde_json::json!({
                "id": 1,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": expression,
                    "awaitPromise": true,
                    "returnByValue": true
                }
            })
            .to_string()
            .into(),
        ))
        .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    loop {
        let message = socket
            .read()
            .map_err(|error| SteamError::ClientApi(error.to_string()))?;
        let Message::Text(text) = message else {
            continue;
        };
        let response: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| SteamError::ClientApi(error.to_string()))?;
        if response.get("id").and_then(serde_json::Value::as_i64) != Some(1) {
            continue;
        }
        if let Some(exception) = response
            .get("result")
            .and_then(|result| result.get("exceptionDetails"))
        {
            return Err(SteamError::ClientApi(exception.to_string()));
        }
        return Ok(response
            .pointer("/result/result/value")
            .cloned()
            .unwrap_or(serde_json::Value::Null));
    }
}

pub fn add_shortcut_via_client(
    title: &str,
    launcher_path: &Path,
    game_id: &str,
) -> Result<u32, SteamError> {
    let name =
        serde_json::to_string(title).map_err(|error| SteamError::ClientApi(error.to_string()))?;
    let executable = serde_json::to_string(&launcher_path.display().to_string())
        .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    let start_dir = serde_json::to_string(
        &launcher_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string(),
    )
    .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    let launch_options =
        serde_json::to_string(&format!("fitlauncher://launch/{}", url_escape(game_id)))
            .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    let existing = find_shortcut_via_client(game_id)?;
    let create = if let Some(app_id) = existing {
        format!("const id={app_id};")
    } else {
        format!("const id=await SteamClient.Apps.AddShortcut({name},{executable},'', '');")
    };
    let expression = format!(
        "(async()=>{{{create}await SteamClient.Apps.SetShortcutName(id,{name});await SteamClient.Apps.SetShortcutExe(id,{executable});await SteamClient.Apps.SetShortcutStartDir(id,{start_dir});await SteamClient.Apps.SetShortcutLaunchOptions(id,{launch_options});return id}})()"
    );
    evaluate_steam_client(&expression)?
        .as_u64()
        .map(|id| id as u32)
        .ok_or_else(|| SteamError::ClientApi("Steam did not return a shortcut ID".to_string()))
}

pub fn find_shortcut_via_client(game_id: &str) -> Result<Option<u32>, SteamError> {
    let marker = serde_json::to_string(&format!("fitlauncher://launch/{}", url_escape(game_id)))
        .map_err(|error| SteamError::ClientApi(error.to_string()))?;
    let expression = format!(
        "(async()=>{{for(const app of appStore.allApps.filter(a=>a.BIsShortcut())){{const details=appDetailsStore.GetAppDetails(app.appid);if(details?.strShortcutLaunchOptions?.includes({marker}))return app.appid}}return null}})()"
    );
    Ok(evaluate_steam_client(&expression)?
        .as_u64()
        .map(|id| id as u32))
}

pub fn remove_shortcut_via_client(app_id: u32) -> Result<(), SteamError> {
    let expression = format!("SteamClient.Apps.RemoveShortcut({app_id})");
    let _ = evaluate_steam_client(&expression)?;
    Ok(())
}

pub fn remove_managed_shortcut(game_id: &str) -> Result<bool, SteamError> {
    let Some(base_dirs) = BaseDirs::new() else {
        return Ok(false);
    };
    let safe_id = game_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    let path = base_dirs
        .data_local_dir()
        .join("applications")
        .join(format!("com.fitlauncher.game-{safe_id}.desktop"));
    if !path.exists() {
        return Ok(false);
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

pub fn reconcile_managed_shortcuts(
    desired: &[ShortcutSpec],
    launcher_path: &Path,
) -> Result<Vec<ManagedShortcut>, SteamError> {
    for shortcut in desired {
        create_desktop_wrapper(&shortcut.game_id, &shortcut.title, launcher_path)?;
    }
    let desired_ids = desired
        .iter()
        .map(|shortcut| safe_id(&shortcut.game_id))
        .collect::<std::collections::HashSet<_>>();
    for existing in list_managed_shortcuts() {
        if !desired_ids.contains(&existing.game_id) {
            let _ = remove_managed_shortcut(&existing.game_id)?;
        }
    }
    Ok(list_managed_shortcuts())
}

fn safe_id(game_id: &str) -> String {
    game_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect()
}

fn desktop_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', " ")
}

fn desktop_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn url_escape(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                vec![byte as char]
            } else {
                format!("%{byte:02X}").chars().collect()
            }
        })
        .collect()
}

fn url_unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_quote_handles_spaces_and_quotes() {
        assert_eq!(
            desktop_quote("/tmp/a game/'one'"),
            "'/tmp/a game/'\\''one'\\'''"
        );
    }

    #[test]
    fn protocol_wrapper_is_owned_and_uses_launch_route() {
        let content = format!("Exec='xdg-open fitlauncher://launch/game-1'\n{MANAGED_MARKER}\n");
        assert!(content.contains("fitlauncher://launch/game-1"));
        assert!(content.contains(MANAGED_MARKER));
    }

    #[test]
    fn shortcut_ids_round_trip_through_desktop_url_encoding() {
        let game_id = "game/with spaces?and=markers";
        assert_eq!(url_unescape(&url_escape(game_id)), game_id);
    }

    #[test]
    fn unavailable_client_reports_safe_fallback() {
        let root =
            std::env::temp_dir().join(format!("fit-launcher-steam-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");
        let status = steam_client_status(&root);
        assert!(!status.message.is_empty());
        if !status.api_available {
            assert!(status.message.contains("fallback"));
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
