//! Cross-platform runtime discovery and launch preparation.
//!
//! Command construction stays separate from Tauri and the frontend so paths
//! and arguments remain structured until the final process is created.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use directories::BaseDirs;
use flate2::read::GzDecoder;
use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tracing::{debug, warn};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub enum RuntimeKind {
    Native,
    Wine,
    Proton,
    Umu,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct RuntimeInstallation {
    pub id: String,
    pub kind: RuntimeKind,
    pub name: String,
    pub version: Option<String>,
    pub root_path: Option<String>,
    pub executable_path: String,
    pub source: String,
    pub available: bool,
    pub validation_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct ProtonRelease {
    pub repository: String,
    pub version: String,
    pub date: String,
    pub download_url: String,
    pub archive_name: String,
    pub release_notes_url: String,
    pub download_size: u64,
    pub installed: bool,
    pub has_update: bool,
    pub install_path: Option<String>,
    pub managed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProtonDownloadProgress {
    pub repository: String,
    pub version: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub phase: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct LinuxToolInstallation {
    pub id: String,
    pub name: String,
    pub executable_path: String,
    pub available: bool,
    pub validation_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct LaunchProfile {
    #[serde(default)]
    pub game_id: Option<String>,
    pub executable_path: String,
    pub working_directory: Option<String>,
    pub arguments: Vec<String>,
    pub runtime: RuntimeKind,
    pub runtime_path: Option<String>,
    pub prefix_path: Option<String>,
    pub environment: Vec<(String, String)>,
    #[serde(default)]
    pub gamescope: bool,
    #[serde(default)]
    pub mangohud: bool,
    #[serde(default)]
    pub gamemode: bool,
}

impl Default for LaunchProfile {
    fn default() -> Self {
        Self {
            game_id: None,
            executable_path: String::new(),
            working_directory: None,
            arguments: Vec::new(),
            runtime: RuntimeKind::Native,
            runtime_path: None,
            prefix_path: None,
            environment: Vec::new(),
            gamescope: false,
            mangohud: false,
            gamemode: false,
        }
    }
}

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("game executable does not exist: {0}")]
    ExecutableMissing(String),
    #[error("game executable is not a file: {0}")]
    ExecutableNotFile(String),
    #[error("working directory does not exist: {0}")]
    WorkingDirectoryMissing(String),
    #[error("runtime executable does not exist: {0}")]
    RuntimeMissing(String),
    #[error("runtime path is required for {0:?}")]
    RuntimePathRequired(RuntimeKind),
    #[error("prefix path is required for {0:?}")]
    PrefixRequired(RuntimeKind),
    #[error("failed to launch process: {0}")]
    Launch(#[from] std::io::Error),
    #[error("process state error: {0}")]
    ProcessState(String),
    #[error("game is already running: {0}")]
    AlreadyRunning(String),
    #[error("Linux helper tool is enabled but was not found on PATH: {0}")]
    ToolMissing(String),
    #[error("runtime import failed: {0}")]
    Import(String),
    #[error("runtime download failed: {0}")]
    Download(String),
}

pub struct PreparedLaunch {
    pub command: Command,
    pub display_command: Vec<String>,
}

const SENSITIVE_KEYWORDS: [&str; 10] = [
    "token",
    "secret",
    "password",
    "passwd",
    "cookie",
    "api_key",
    "apikey",
    "authorization",
    "credential",
    "bearer",
];

fn is_sensitive_key(key: &str) -> bool {
    let key = key
        .trim_start_matches('-')
        .trim_end_matches(':')
        .to_ascii_lowercase();
    SENSITIVE_KEYWORDS
        .iter()
        .any(|keyword| key == *keyword || key.contains(keyword))
}

/// Redact credential-like command arguments while preserving the executable
/// and option names needed to diagnose a launch.
pub fn redact_command_parts(parts: &[String]) -> Vec<String> {
    let mut redact_next = false;
    parts
        .iter()
        .map(|part| {
            if redact_next {
                redact_next = part.eq_ignore_ascii_case("bearer");
                return "<redacted>".to_string();
            }
            if let Some((key, _value)) = part.split_once('=')
                && is_sensitive_key(key)
            {
                return format!("{}=<redacted>", key);
            }
            if is_sensitive_key(part) {
                redact_next = true;
            }
            part.clone()
        })
        .collect()
}

/// Redact credential-like key/value tokens in application log excerpts.
pub fn redact_text(text: &str) -> String {
    let mut redact_next = false;
    text.split_whitespace()
        .map(|token| {
            if redact_next {
                redact_next = token.eq_ignore_ascii_case("bearer");
                return "<redacted>".to_string();
            }
            if let Some((key, _value)) = token.split_once('=')
                && is_sensitive_key(key)
            {
                return format!("{}=<redacted>", key);
            }
            if is_sensitive_key(token) {
                redact_next = true;
            }
            token.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl std::fmt::Debug for PreparedLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedLaunch")
            .field("display_command", &self.display_command)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    pub started_at: String,
    pub executable_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct ProcessExit {
    pub pid: u32,
    pub success: bool,
    pub code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct LaunchSession {
    pub pid: u32,
    pub game_id: Option<String>,
    pub executable_path: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub success: Option<bool>,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub duration_seconds: Option<i64>,
}

type ProcessEntry = (Child, RunningProcess, Option<String>);
type ProcessTable = HashMap<u32, ProcessEntry>;

pub struct RuntimeManager {
    processes: Arc<Mutex<ProcessTable>>,
}

impl Clone for RuntimeManager {
    fn clone(&self) -> Self {
        Self {
            processes: Arc::clone(&self.processes),
        }
    }
}

impl Default for RuntimeManager {
    fn default() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl RuntimeManager {
    pub fn launch(&self, profile: &LaunchProfile) -> Result<RunningProcess, RuntimeError> {
        if let Some(game_id) = profile.game_id.as_deref() {
            let _ = self.list()?;
            let processes = self
                .processes
                .lock()
                .map_err(|_| RuntimeError::ProcessState("process state lock poisoned".into()))?;
            if processes
                .values()
                .any(|(_, _, running_game_id)| running_game_id.as_deref() == Some(game_id))
            {
                return Err(RuntimeError::AlreadyRunning(game_id.to_string()));
            }
        }
        let child = launch(profile)?;
        let pid = child.id();
        let process = RunningProcess {
            pid,
            started_at: chrono::Utc::now().to_rfc3339(),
            executable_path: profile.executable_path.clone(),
        };
        self.processes
            .lock()
            .map_err(|_| RuntimeError::ProcessState("process state lock poisoned".into()))?
            .insert(pid, (child, process.clone(), profile.game_id.clone()));
        let _ = persist_session(&LaunchSession {
            pid,
            game_id: profile.game_id.clone(),
            executable_path: profile.executable_path.clone(),
            started_at: process.started_at.clone(),
            ended_at: None,
            success: None,
            exit_code: None,
            duration_seconds: None,
        });
        Ok(process)
    }

    pub fn list(&self) -> Result<Vec<RunningProcess>, RuntimeError> {
        let mut processes = self
            .processes
            .lock()
            .map_err(|_| RuntimeError::ProcessState("process state lock poisoned".into()))?;
        let exited = processes
            .iter_mut()
            .filter_map(|(pid, (child, _, _))| match child.try_wait() {
                Ok(Some(status)) => Some((*pid, status.success(), status.code())),
                _ => None,
            })
            .collect::<Vec<_>>();
        for (pid, success, code) in exited {
            if !success {
                warn!(pid, exit_code = ?code, "runtime exited unsuccessfully");
            }
            let _ = update_session(pid, success, code);
            processes.remove(&pid);
        }
        Ok(processes
            .values()
            .map(|(_, process, _)| process.clone())
            .collect())
    }

    pub fn stop(&self, pid: u32, force: bool) -> Result<bool, RuntimeError> {
        let mut processes = self
            .processes
            .lock()
            .map_err(|_| RuntimeError::ProcessState("process state lock poisoned".into()))?;
        let Some((child, _, _)) = processes.get_mut(&pid) else {
            return Ok(false);
        };
        if force || child.try_wait()?.is_none() {
            terminate_child_process(child, force)?;
        } else {
            let _ = child.wait();
        }
        let _ = update_session(pid, false, None);
        processes.remove(&pid);
        Ok(true)
    }

    pub fn wait_for(&self, pid: u32) -> Result<Option<ProcessExit>, RuntimeError> {
        let mut processes = self
            .processes
            .lock()
            .map_err(|_| RuntimeError::ProcessState("process state lock poisoned".into()))?;
        let Some((mut child, _, _)) = processes.remove(&pid) else {
            return Ok(None);
        };
        let status = child.wait()?;
        if !status.success() {
            warn!(pid, exit_code = ?status.code(), "runtime exited unsuccessfully");
        }
        let _ = update_session(pid, status.success(), status.code());
        Ok(Some(ProcessExit {
            pid,
            success: status.success(),
            code: status.code(),
        }))
    }
}

fn sessions_path() -> Option<PathBuf> {
    BaseDirs::new().map(|dirs| {
        dirs.data_dir()
            .join("fitlauncher")
            .join("launch-sessions.json")
    })
}

fn read_sessions() -> Vec<LaunchSession> {
    let Some(path) = sessions_path() else {
        return Vec::new();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

pub fn list_launch_sessions() -> Vec<LaunchSession> {
    let mut sessions = read_sessions();
    let mut changed = false;
    for session in &mut sessions {
        if session.ended_at.is_none() && !process_exists(session.pid) {
            session.ended_at = Some(chrono::Utc::now().to_rfc3339());
            session.success = Some(false);
            session.duration_seconds = chrono::DateTime::parse_from_rfc3339(&session.started_at)
                .ok()
                .map(|started| {
                    (chrono::Utc::now() - started.with_timezone(&chrono::Utc))
                        .num_seconds()
                        .max(0)
                });
            changed = true;
        }
    }
    if changed {
        let _ = write_sessions(&sessions);
    }
    sessions
}

pub fn clear_launch_sessions() -> Result<(), std::io::Error> {
    write_sessions(&[])
}

pub fn export_launch_sessions(path: impl AsRef<Path>) -> Result<(), std::io::Error> {
    std::fs::write(
        path,
        serde_json::to_vec_pretty(&list_launch_sessions()).unwrap_or_default(),
    )
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(unix))]
fn process_exists(_pid: u32) -> bool {
    true
}

fn write_sessions(sessions: &[LaunchSession]) -> Result<(), std::io::Error> {
    let Some(path) = sessions_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        path,
        serde_json::to_vec_pretty(sessions).unwrap_or_default(),
    )
}

fn persist_session(session: &LaunchSession) -> Result<(), std::io::Error> {
    let mut sessions = read_sessions();
    sessions.retain(|existing| existing.pid != session.pid);
    sessions.push(session.clone());
    write_sessions(&sessions)
}

fn update_session(pid: u32, success: bool, exit_code: Option<i32>) -> Result<(), std::io::Error> {
    let mut sessions = read_sessions();
    if let Some(session) = sessions.iter_mut().find(|session| session.pid == pid) {
        session.ended_at = Some(chrono::Utc::now().to_rfc3339());
        session.success = Some(success);
        session.exit_code = exit_code;
        session.duration_seconds = chrono::DateTime::parse_from_rfc3339(&session.started_at)
            .ok()
            .map(|started| {
                (chrono::Utc::now() - started.with_timezone(&chrono::Utc))
                    .num_seconds()
                    .max(0)
            });
    }
    write_sessions(&sessions)
}

fn require_file(path: &Path, runtime: bool) -> Result<(), RuntimeError> {
    if !path.exists() {
        return if runtime {
            Err(RuntimeError::RuntimeMissing(path.display().to_string()))
        } else {
            Err(RuntimeError::ExecutableMissing(path.display().to_string()))
        };
    }
    if !path.is_file() {
        return if runtime {
            Err(RuntimeError::RuntimeMissing(path.display().to_string()))
        } else {
            Err(RuntimeError::ExecutableNotFile(path.display().to_string()))
        };
    }
    Ok(())
}

fn apply_common(profile: &LaunchProfile, command: &mut Command) -> Result<(), RuntimeError> {
    if let Some(directory) = profile.working_directory.as_deref() {
        let path = Path::new(directory);
        if !path.is_dir() {
            return Err(RuntimeError::WorkingDirectoryMissing(directory.to_string()));
        }
        command.current_dir(path);
    }

    for (key, value) in &profile.environment {
        command.env(key, value);
    }

    Ok(())
}

pub fn prepare_launch(profile: &LaunchProfile) -> Result<PreparedLaunch, RuntimeError> {
    let executable = PathBuf::from(&profile.executable_path);
    require_file(&executable, false)?;

    let mut display_command = Vec::new();
    let mut command = match profile.runtime {
        RuntimeKind::Native => {
            let mut command = Command::new(&executable);
            display_command.push(profile.executable_path.clone());
            command.args(&profile.arguments);
            command
        }
        RuntimeKind::Wine => {
            let runtime = profile
                .runtime_path
                .as_deref()
                .ok_or(RuntimeError::RuntimePathRequired(RuntimeKind::Wine))?;
            let runtime = Path::new(runtime);
            require_file(runtime, true)?;
            let prefix = profile
                .prefix_path
                .as_deref()
                .ok_or(RuntimeError::PrefixRequired(RuntimeKind::Wine))?;
            let mut command = Command::new(runtime);
            command.arg(&executable).args(&profile.arguments);
            command.env("WINEPREFIX", prefix);
            command.env("WINEDLLOVERRIDES", "winemenubuilder.exe=d");
            display_command.extend([
                runtime.display().to_string(),
                executable.display().to_string(),
            ]);
            command
        }
        RuntimeKind::Proton => {
            let runtime = profile
                .runtime_path
                .as_deref()
                .ok_or(RuntimeError::RuntimePathRequired(RuntimeKind::Proton))?;
            let runtime = Path::new(runtime);
            require_file(runtime, true)?;
            let prefix = profile
                .prefix_path
                .as_deref()
                .ok_or(RuntimeError::PrefixRequired(RuntimeKind::Proton))?;
            let steam_install_path = steam_install_path_for_runtime(runtime);
            let game_id = profile
                .game_id
                .as_deref()
                .map(|id| format!("fitlauncher-{id}"))
                .unwrap_or_else(|| "fitlauncher-default".to_string());
            let install_path = profile
                .working_directory
                .as_deref()
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
                .or_else(|| executable.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));

            // Heroic uses umu-run for Proton outside Steam. It supplies the
            // selected Proton directory through PROTONPATH and lets umu set up
            // the Steam Runtime/container correctly. Fall back to Proton's
            // native launcher when umu is unavailable.
            let (mut command, uses_umu) = if let Some(umu) = find_on_path("umu-run") {
                let mut command = Command::new(umu);
                command.arg(&executable).args(&profile.arguments);
                (command, true)
            } else {
                let mut command = Command::new(runtime);
                command.arg("run").arg(&executable).args(&profile.arguments);
                (command, false)
            };
            command.env("PROTONPATH", runtime.parent().unwrap_or(runtime));
            command.env("GAMEID", &game_id);
            command.env("STEAM_COMPAT_INSTALL_PATH", &install_path);
            command.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &steam_install_path);
            command.env("STEAM_COMPAT_DATA_PATH", prefix);
            command.env("WINEPREFIX", prefix);
            command.env("STEAM_COMPAT_APP_ID", "0");
            command.env("SteamAppId", "0");
            command.env("SteamGameId", &game_id);
            display_command.extend([
                if uses_umu {
                    "umu-run".to_string()
                } else {
                    runtime.display().to_string()
                },
                executable.display().to_string(),
            ]);
            command
        }
        RuntimeKind::Umu => {
            let runtime = profile
                .runtime_path
                .as_deref()
                .ok_or(RuntimeError::RuntimePathRequired(RuntimeKind::Umu))?;
            let runtime = Path::new(runtime);
            require_file(runtime, true)?;
            let prefix = profile
                .prefix_path
                .as_deref()
                .ok_or(RuntimeError::PrefixRequired(RuntimeKind::Umu))?;
            let mut command = Command::new(runtime);
            command.arg(&executable).args(&profile.arguments);
            command.env("WINEPREFIX", prefix);
            command.env("STEAM_COMPAT_DATA_PATH", prefix);
            if let Some(game_id) = profile.game_id.as_deref() {
                command.env("GAMEID", game_id);
            }
            display_command.extend([
                runtime.display().to_string(),
                executable.display().to_string(),
            ]);
            command
        }
        RuntimeKind::Custom => {
            let runtime = profile
                .runtime_path
                .as_deref()
                .ok_or(RuntimeError::RuntimePathRequired(RuntimeKind::Custom))?;
            let runtime = Path::new(runtime);
            require_file(runtime, true)?;
            let mut command = Command::new(runtime);
            command.arg(&executable).args(&profile.arguments);
            display_command.extend([
                runtime.display().to_string(),
                executable.display().to_string(),
            ]);
            command
        }
    };

    apply_common(profile, &mut command)?;
    if profile.mangohud {
        if find_on_path("mangohud").is_none() {
            return Err(RuntimeError::ToolMissing("mangohud".to_string()));
        }
        command.env("MANGOHUD", "1");
    }
    if profile.gamemode {
        let gamemoderun = find_on_path("gamemoderun")
            .ok_or_else(|| RuntimeError::ToolMissing("gamemoderun".to_string()))?;
        command = wrap_command(gamemoderun, command, &mut display_command);
    }
    if profile.gamescope {
        let gamescope = find_on_path("gamescope")
            .ok_or_else(|| RuntimeError::ToolMissing("gamescope".to_string()))?;
        command = wrap_command(gamescope, command, &mut display_command);
    }
    display_command = redact_command_parts(&display_command);
    Ok(PreparedLaunch {
        command,
        display_command,
    })
}

fn wrap_command(wrapper: PathBuf, inner: Command, display_command: &mut Vec<String>) -> Command {
    let program = inner.get_program().to_os_string();
    let args = inner
        .get_args()
        .map(|arg| arg.to_os_string())
        .collect::<Vec<_>>();
    let envs = inner
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key.to_os_string(), value.to_os_string())))
        .collect::<Vec<_>>();
    let cwd = inner.get_current_dir().map(PathBuf::from);
    let mut wrapped = Command::new(wrapper.clone());
    wrapped.arg(program).args(args);
    for (key, value) in envs {
        wrapped.env(key, value);
    }
    if let Some(cwd) = cwd {
        wrapped.current_dir(cwd);
    }
    display_command.insert(0, wrapper.display().to_string());
    wrapped
}

pub fn launch(profile: &LaunchProfile) -> Result<Child, RuntimeError> {
    let mut prepared = prepare_launch(profile)?;
    #[cfg(unix)]
    use std::os::unix::process::CommandExt;
    #[cfg(unix)]
    prepared.command.process_group(0);
    prepared
        .command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    debug!(command = ?prepared.display_command, "launching game runtime");
    let mut child = prepared.command.spawn()?;
    if let Some(stdout) = child.stdout.take() {
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                debug!(target: "fit_launcher_runtime::game", "{line}");
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                warn!(target: "fit_launcher_runtime::game", "{line}");
            }
        });
    }
    Ok(child)
}

/// Launch a runtime while retaining bounded stdout/stderr pipes for installer
/// diagnostics. Game launches intentionally continue to discard their output.
pub fn launch_with_output(profile: &LaunchProfile) -> Result<Child, RuntimeError> {
    let mut prepared = prepare_launch(profile)?;
    #[cfg(unix)]
    use std::os::unix::process::CommandExt;
    #[cfg(unix)]
    prepared.command.process_group(0);
    prepared
        .command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    debug!(command = ?prepared.display_command, "launching runtime with captured output");
    Ok(prepared.command.spawn()?)
}

/// Terminate a Linux runtime process and all descendants in its process group.
/// Windows keeps the existing child-process behavior because its process-tree
/// semantics are handled by the native installer/runtime integrations.
pub fn terminate_child_process(child: &mut Child, force: bool) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        let signal = if force { "-KILL" } else { "-TERM" };
        let _ = Command::new("kill")
            .args([signal, &format!("-{}", child.id())])
            .status();
    }
    if force {
        let _ = child.kill();
    }
    let _ = child.wait()?;
    Ok(())
}

pub fn launch_native_path(path: impl Into<PathBuf>) -> Result<u32, RuntimeError> {
    let path = path.into();
    let profile = LaunchProfile {
        working_directory: path.parent().map(|p| p.to_string_lossy().into_owned()),
        executable_path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };
    Ok(launch(&profile)?.id())
}

pub fn default_prefix_path(game_id: &str) -> Option<PathBuf> {
    BaseDirs::new().map(|dirs| {
        dirs.data_dir()
            .join("fitlauncher")
            .join("prefixes")
            .join(game_id)
    })
}

pub fn initialize_prefix(path: impl Into<PathBuf>) -> Result<PathBuf, RuntimeError> {
    let path = path.into();
    std::fs::create_dir_all(&path).map_err(RuntimeError::Launch)?;
    Ok(path)
}

pub fn new_game_id() -> String {
    Uuid::new_v4().to_string()
}

pub fn discover_runtimes() -> Vec<RuntimeInstallation> {
    discover_runtimes_with_directory(None)
}

pub fn default_runtime_directory() -> PathBuf {
    BaseDirs::new()
        .map(|dirs| dirs.config_dir().join("fitlauncher").join("runtimes"))
        .unwrap_or_else(|| PathBuf::from("runtimes"))
}

/// Discover system runtimes plus optional managed runtime installations.
/// The managed directory is intentionally supplied by the caller so runtime
/// discovery remains independent from the settings/config crate.
pub fn discover_runtimes_with_directory(
    managed_directory: Option<&Path>,
) -> Vec<RuntimeInstallation> {
    let mut runtimes = Vec::new();
    let path_candidates = [
        (RuntimeKind::Wine, "wine"),
        (RuntimeKind::Umu, "umu-run"),
        (RuntimeKind::Proton, "proton"),
    ];

    for (kind, executable) in path_candidates {
        if let Some(path) = find_on_path(executable) {
            runtimes.push(RuntimeInstallation {
                id: format!("path:{executable}"),
                kind,
                name: executable.to_string(),
                version: runtime_version(&path),
                root_path: path.parent().map(|p| p.display().to_string()),
                executable_path: path.display().to_string(),
                source: "PATH".to_string(),
                available: true,
                validation_message: None,
            });
        }
    }

    let mut search_roots = proton_search_roots();
    let managed_directory = managed_directory
        .map(Path::to_path_buf)
        .or_else(|| Some(default_runtime_directory()));
    if let Some(directory) = managed_directory.filter(|path| path.is_dir()) {
        search_roots.push(directory.to_path_buf());
    }
    // Steam commonly exposes the same install through `.steam/root`,
    // `.steam/steam`, and `.local/share/Steam` symlinks. Canonicalize before
    // scanning so the manager does not show the same Proton three times.
    search_roots = search_roots
        .into_iter()
        .map(|root| fs::canonicalize(&root).unwrap_or(root))
        .collect();
    search_roots.sort();
    search_roots.dedup();

    for root in search_roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let candidate = entry.path();
            let proton = candidate.join("proton");
            if proton.is_file() {
                runtimes.push(RuntimeInstallation {
                    id: format!("proton:{}", candidate.display()),
                    kind: RuntimeKind::Proton,
                    name: candidate
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Proton")
                        .to_string(),
                    version: runtime_version(&proton).or_else(|| {
                        candidate
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_string)
                    }),
                    root_path: Some(candidate.display().to_string()),
                    executable_path: proton.display().to_string(),
                    source: root.display().to_string(),
                    available: true,
                    validation_message: None,
                });
                continue;
            }

            // Heroic-managed Wine builds use a conventional bin/wine layout
            // rather than Proton's top-level launcher. Keep them in the same
            // catalog so an existing Heroic installation can be reused.
            let wine = candidate.join("bin/wine");
            if wine.is_file() {
                runtimes.push(RuntimeInstallation {
                    id: format!("wine:{}", candidate.display()),
                    kind: RuntimeKind::Wine,
                    name: candidate
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Wine")
                        .to_string(),
                    version: runtime_version(&wine).or_else(|| {
                        candidate
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_string)
                    }),
                    root_path: Some(candidate.display().to_string()),
                    executable_path: wine.display().to_string(),
                    source: root.display().to_string(),
                    available: true,
                    validation_message: None,
                });
            }
        }
    }

    let mut seen = HashSet::new();
    runtimes.retain(|runtime| {
        let executable = Path::new(&runtime.executable_path);
        let executable = fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
        let identity = format!("{:?}:{}", runtime.kind, executable.display());
        seen.insert(identity)
    });

    runtimes
}

fn copy_directory(source: &Path, destination: &Path) -> Result<(), RuntimeError> {
    fs::create_dir_all(destination).map_err(|error| RuntimeError::Import(error.to_string()))?;
    for entry in fs::read_dir(source).map_err(|error| RuntimeError::Import(error.to_string()))? {
        let entry = entry.map_err(|error| RuntimeError::Import(error.to_string()))?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if source_path.is_dir() {
            copy_directory(&source_path, &destination_path)?;
        } else {
            fs::copy(&source_path, &destination_path)
                .map_err(|error| RuntimeError::Import(error.to_string()))?;
        }
    }
    Ok(())
}

pub fn import_runtime(
    source: impl AsRef<Path>,
    destination_root: impl AsRef<Path>,
) -> Result<RuntimeInstallation, RuntimeError> {
    let source = source.as_ref();
    if !source.is_dir() {
        return Err(RuntimeError::Import(format!(
            "{} is not a directory",
            source.display()
        )));
    }
    let proton = source.join("proton");
    if !proton.is_file() {
        return Err(RuntimeError::Import(
            "The selected folder does not contain a proton launcher".into(),
        ));
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("Imported-Proton");
    let destination = destination_root.as_ref().join(name);
    if destination.exists() {
        fs::remove_dir_all(&destination)
            .map_err(|error| RuntimeError::Import(error.to_string()))?;
    }
    copy_directory(source, &destination)?;
    let installation = validate_runtime_installation(&RuntimeInstallation {
        id: format!("proton:{}", destination.display()),
        kind: RuntimeKind::Proton,
        name: name.to_string(),
        version: runtime_version(&destination.join("proton")),
        root_path: Some(destination.display().to_string()),
        executable_path: destination.join("proton").display().to_string(),
        source: "Imported".to_string(),
        available: true,
        validation_message: None,
    });
    if !installation.available {
        let message = installation
            .validation_message
            .unwrap_or_else(|| "Imported Proton build failed validation".to_string());
        let _ = fs::remove_dir_all(&destination);
        return Err(RuntimeError::Import(message));
    }
    Ok(installation)
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    published_at: String,
    html_url: String,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

fn select_ge_proton_asset<'a>(
    assets: &'a [GithubAsset],
    architecture: &str,
) -> Option<&'a GithubAsset> {
    let suffix = format!("-{architecture}.tar.gz");
    assets.iter().find(|asset| asset.name.ends_with(&suffix))
}

fn select_proton_asset<'a>(
    assets: &'a [GithubAsset],
    repository: &str,
    architecture: &str,
) -> Option<&'a GithubAsset> {
    let (suffix, fallback_suffix) = match repository {
        "GE-Proton" => (format!("-{architecture}.tar.gz"), None),
        "Proton-CachyOS" => {
            let arch = if architecture == "aarch64" {
                "arm64"
            } else {
                "x86_64"
            };
            (
                format!("-{arch}.tar.xz"),
                (arch == "x86_64").then(|| "-x86_64-llvm.tar.xz".to_string()),
            )
        }
        _ => return None,
    };
    assets
        .iter()
        .find(|asset| asset.name.ends_with(&suffix))
        .or_else(|| {
            fallback_suffix
                .as_deref()
                .and_then(|suffix| assets.iter().find(|asset| asset.name.ends_with(suffix)))
        })
}

fn proton_repository_url(repository: &str) -> Option<&'static str> {
    match repository {
        "GE-Proton" => {
            Some("https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases")
        }
        "Proton-CachyOS" => Some("https://api.github.com/repos/CachyOS/proton-cachyos/releases"),
        _ => None,
    }
}

fn proton_release_matches(runtime: &RuntimeInstallation, repository: &str, version: &str) -> bool {
    if runtime.kind != RuntimeKind::Proton {
        return false;
    }
    let runtime_name = runtime_identity(runtime);
    let version = version.to_ascii_lowercase();
    match repository {
        "GE-Proton" => {
            runtime_name.contains(&version)
                || version
                    .strip_prefix("ge-proton")
                    .is_some_and(|suffix| runtime_name.contains(&format!("proton-ge{suffix}")))
        }
        "Proton-CachyOS" => runtime_name.contains("cachy") && runtime_name.contains(&version),
        _ => false,
    }
}

fn runtime_identity(runtime: &RuntimeInstallation) -> String {
    [
        runtime.name.as_str(),
        runtime.version.as_deref().unwrap_or_default(),
        runtime.root_path.as_deref().unwrap_or_default(),
    ]
    .join(" ")
    .to_ascii_lowercase()
}

fn runtime_matches_repository(runtime: &RuntimeInstallation, repository: &str) -> bool {
    if runtime.kind != RuntimeKind::Proton {
        return false;
    }
    let identity = runtime_identity(runtime);
    match repository {
        "GE-Proton" => identity.contains("ge-proton") || identity.contains("proton-ge"),
        "Proton-CachyOS" => identity.contains("cachy"),
        _ => false,
    }
}

fn is_managed_runtime(runtime: &RuntimeInstallation, managed_directory: Option<&Path>) -> bool {
    let Some(root_path) = runtime.root_path.as_deref() else {
        return false;
    };
    let Some(managed_directory) = managed_directory else {
        return false;
    };
    let root = fs::canonicalize(root_path).unwrap_or_else(|_| PathBuf::from(root_path));
    let managed =
        fs::canonicalize(managed_directory).unwrap_or_else(|_| managed_directory.to_path_buf());
    root.starts_with(managed)
}

pub async fn list_proton_releases(
    repository: &str,
    managed_directory: Option<&Path>,
) -> Result<Vec<ProtonRelease>, RuntimeError> {
    let url = proton_repository_url(repository).ok_or_else(|| {
        RuntimeError::Download(format!("Unsupported Proton repository: {repository}"))
    })?;
    let client = Client::builder()
        .user_agent("FitLauncher/ProtonManager")
        .build()
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let releases = client
        .get(format!("{url}?per_page=50"))
        .send()
        .await
        .map_err(|error| RuntimeError::Download(error.to_string()))?
        .error_for_status()
        .map_err(|error| RuntimeError::Download(error.to_string()))?
        .json::<Vec<GithubRelease>>()
        .await
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let architecture = std::env::consts::ARCH;
    let installed = discover_runtimes_with_directory(managed_directory);
    let mut result = releases
        .into_iter()
        .filter_map(|release| {
            let asset = select_proton_asset(&release.assets, repository, architecture)?;
            let installed_runtime = installed
                .iter()
                .find(|runtime| proton_release_matches(runtime, repository, &release.tag_name));
            let managed = installed_runtime
                .is_some_and(|runtime| is_managed_runtime(runtime, managed_directory));
            Some(ProtonRelease {
                repository: repository.to_string(),
                version: release.tag_name,
                date: release
                    .published_at
                    .split('T')
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                download_url: asset.browser_download_url.clone(),
                archive_name: asset.name.clone(),
                release_notes_url: release.html_url,
                download_size: asset.size,
                installed: installed_runtime.is_some_and(|runtime| runtime.available),
                has_update: false,
                install_path: installed_runtime.and_then(|runtime| runtime.root_path.clone()),
                managed,
            })
        })
        .collect::<Vec<_>>();

    // Keep locally discovered Steam/system builds visible even when their
    // names do not correspond to a current GitHub release. This mirrors
    // Heroic's behavior of retaining installed entries across refreshes.
    for runtime in installed
        .iter()
        .filter(|runtime| runtime.available && runtime_matches_repository(runtime, repository))
    {
        let already_listed = result
            .iter()
            .any(|release| release.install_path.as_deref() == runtime.root_path.as_deref());
        if already_listed {
            continue;
        }
        result.push(ProtonRelease {
            repository: repository.to_string(),
            version: runtime.name.clone(),
            date: "Installed".to_string(),
            download_url: String::new(),
            archive_name: String::new(),
            release_notes_url: String::new(),
            download_size: 0,
            installed: true,
            has_update: false,
            install_path: runtime.root_path.clone(),
            managed: is_managed_runtime(runtime, managed_directory),
        });
    }

    Ok(result)
}

fn find_proton_directory(root: &Path) -> Option<PathBuf> {
    if root.join("proton").is_file() {
        return Some(root.to_path_buf());
    }
    fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        path.is_dir()
            .then(|| find_proton_directory(&path))
            .flatten()
    })
}

pub async fn download_latest_ge_proton(
    destination_root: impl AsRef<Path>,
) -> Result<RuntimeInstallation, RuntimeError> {
    let client = Client::builder()
        .user_agent("FitLauncher/ProtonManager")
        .build()
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let release = client
        .get("https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases/latest")
        .send()
        .await
        .map_err(|error| RuntimeError::Download(error.to_string()))?
        .error_for_status()
        .map_err(|error| RuntimeError::Download(error.to_string()))?
        .json::<GithubRelease>()
        .await
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let architecture = std::env::consts::ARCH;
    let asset = select_ge_proton_asset(&release.assets, architecture).ok_or_else(|| {
        RuntimeError::Download(format!(
            "No GE-Proton {architecture} tarball was found in the latest release"
        ))
    })?;
    download_proton_release(
        destination_root,
        "GE-Proton",
        &release.tag_name,
        &asset.browser_download_url,
        &asset.name,
    )
    .await
}

pub async fn download_proton_release(
    destination_root: impl AsRef<Path>,
    repository: &str,
    release_tag: &str,
    download_url: &str,
    archive_name: &str,
) -> Result<RuntimeInstallation, RuntimeError> {
    download_proton_release_with_progress(
        destination_root,
        repository,
        release_tag,
        download_url,
        archive_name,
        |_| {},
        || false,
    )
    .await
}

pub async fn download_proton_release_with_progress(
    destination_root: impl AsRef<Path>,
    repository: &str,
    release_tag: &str,
    download_url: &str,
    archive_name: &str,
    mut progress: impl FnMut(ProtonDownloadProgress) + Send + 'static,
    should_cancel: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<RuntimeInstallation, RuntimeError> {
    let expected_host = match repository {
        "GE-Proton" => "https://github.com/GloriousEggroll/",
        "Proton-CachyOS" => "https://github.com/CachyOS/",
        _ => {
            return Err(RuntimeError::Download(format!(
                "Unsupported Proton repository: {repository}"
            )));
        }
    };
    let archive_name = Path::new(archive_name)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| *name == archive_name)
        .ok_or_else(|| RuntimeError::Download("The Proton archive name is invalid".into()))?;
    if !download_url.starts_with(expected_host)
        || !(archive_name.ends_with(".tar.gz") || archive_name.ends_with(".tar.xz"))
    {
        return Err(RuntimeError::Download(
            "The Proton release download URL is not trusted or has an unsupported archive format"
                .into(),
        ));
    }
    let client = Client::builder()
        .user_agent("FitLauncher/ProtonManager")
        .build()
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let response = client
        .get(download_url)
        .send()
        .await
        .map_err(|error| RuntimeError::Download(error.to_string()))?
        .error_for_status()
        .map_err(|error| RuntimeError::Download(error.to_string()))?;

    let destination_root = destination_root.as_ref().to_path_buf();
    let staging = destination_root.join(format!(".download-{}", Uuid::new_v4()));
    fs::create_dir_all(&staging).map_err(|error| RuntimeError::Download(error.to_string()))?;
    let archive_path = staging.join(archive_name);
    let architecture = std::env::consts::ARCH;
    let total_bytes = response.content_length();
    let mut response_stream = response.bytes_stream();
    let download_result = async {
        let mut archive_file = tokio::fs::File::create(&archive_path)
            .await
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
        let mut downloaded_bytes = 0;
        let mut last_report = Instant::now();
        progress(ProtonDownloadProgress {
            repository: repository.to_string(),
            version: release_tag.to_string(),
            downloaded_bytes,
            total_bytes,
            phase: "downloading".to_string(),
        });
        while let Some(chunk) = response_stream.next().await {
            let chunk = chunk.map_err(|error| RuntimeError::Download(error.to_string()))?;
            if should_cancel() {
                return Err(RuntimeError::Download("Proton download cancelled".into()));
            }
            downloaded_bytes = downloaded_bytes.saturating_add(chunk.len() as u64);
            archive_file
                .write_all(&chunk)
                .await
                .map_err(|error| RuntimeError::Download(error.to_string()))?;
            let complete = total_bytes.is_some_and(|total| downloaded_bytes >= total);
            if complete
                || downloaded_bytes >= 1_048_576
                    && last_report.elapsed() >= Duration::from_millis(250)
            {
                progress(ProtonDownloadProgress {
                    repository: repository.to_string(),
                    version: release_tag.to_string(),
                    downloaded_bytes,
                    total_bytes,
                    phase: "downloading".to_string(),
                });
                last_report = Instant::now();
            }
        }
        archive_file
            .flush()
            .await
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
        Ok::<(), RuntimeError>(())
    }
    .await;
    if let Err(error) = download_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    if should_cancel() {
        let _ = fs::remove_dir_all(&staging);
        return Err(RuntimeError::Download("Proton download cancelled".into()));
    }

    let release_tag = release_tag.to_string();
    let repository = repository.to_string();
    let extraction_staging = staging.clone();
    let extraction_archive = archive_path.clone();
    let extraction_destination = destination_root.clone();
    let archive_name = archive_name.to_string();
    progress(ProtonDownloadProgress {
        repository: repository.to_string(),
        version: release_tag.to_string(),
        downloaded_bytes: total_bytes.unwrap_or_default(),
        total_bytes,
        phase: "extracting".to_string(),
    });
    let extraction_release_tag = release_tag.clone();
    let extraction_repository = repository.clone();
    let result = tokio::task::spawn_blocking(move || {
        install_ge_proton_archive(
            &extraction_archive,
            &extraction_staging,
            &extraction_destination,
            &extraction_release_tag,
            architecture,
            &extraction_repository,
            &archive_name,
        )
    })
    .await
    .map_err(|error| RuntimeError::Download(format!("Proton extraction task failed: {error}")))?;
    let _ = fs::remove_dir_all(&staging);
    if result.is_ok() {
        progress(ProtonDownloadProgress {
            repository: repository.to_string(),
            version: release_tag.to_string(),
            downloaded_bytes: total_bytes.unwrap_or_default(),
            total_bytes,
            phase: "complete".to_string(),
        });
    }
    result
}

fn install_ge_proton_archive(
    archive_path: &Path,
    staging: &Path,
    destination_root: &Path,
    release_tag: &str,
    architecture: &str,
    repository: &str,
    archive_name: &str,
) -> Result<RuntimeInstallation, RuntimeError> {
    if archive_name.ends_with(".tar.xz") {
        let status = Command::new("tar")
            .args(["-xJf"])
            .arg(archive_path)
            .args(["-C"])
            .arg(staging)
            .status()
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
        if !status.success() {
            return Err(RuntimeError::Download(format!(
                "tar failed to extract {} with status {status}",
                archive_path.display()
            )));
        }
    } else {
        let archive_file = fs::File::open(archive_path)
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
        let decoder = GzDecoder::new(archive_file);
        let mut archive = tar::Archive::new(decoder);
        archive
            .unpack(staging)
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
    }
    let extracted = find_proton_directory(staging).ok_or_else(|| {
        RuntimeError::Download("Downloaded archive does not contain a proton launcher".into())
    })?;
    let name = release_tag.replace(
        |character: char| {
            !character.is_ascii_alphanumeric() && character != '-' && character != '.'
        },
        "-",
    );
    let destination = destination_root.join(name);
    if destination.exists() {
        fs::remove_dir_all(&destination)
            .map_err(|error| RuntimeError::Download(error.to_string()))?;
    }
    fs::rename(&extracted, &destination)
        .map_err(|error| RuntimeError::Download(error.to_string()))?;
    let installation = validate_runtime_installation(&RuntimeInstallation {
        id: format!("proton:{}", destination.display()),
        kind: RuntimeKind::Proton,
        name: destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("GE-Proton")
            .to_string(),
        version: runtime_version(&destination.join("proton")),
        root_path: Some(destination.display().to_string()),
        executable_path: destination.join("proton").display().to_string(),
        source: format!("{repository} {architecture} download"),
        available: true,
        validation_message: None,
    });
    if !installation.available {
        let message = installation
            .validation_message
            .unwrap_or_else(|| "Downloaded Proton build failed validation".to_string());
        let _ = fs::remove_dir_all(&destination);
        return Err(RuntimeError::Download(message));
    }
    Ok(installation)
}

pub fn discover_linux_tools() -> Vec<LinuxToolInstallation> {
    ["gamescope", "mangohud", "mangoapp", "gamemoderun"]
        .into_iter()
        .map(|name| {
            let path = find_on_path(name);
            LinuxToolInstallation {
                id: format!("path:{name}"),
                name: name.to_string(),
                executable_path: path
                    .as_ref()
                    .map_or_else(|| name.to_string(), |path| path.display().to_string()),
                available: path.is_some(),
                validation_message: path.is_none().then(|| "Not found on PATH".to_string()),
            }
        })
        .collect()
}

fn proton_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(base_dirs) = BaseDirs::new() {
        let home = base_dirs.home_dir();
        let steam_roots = [
            home.join(".steam/root"),
            home.join(".steam/steam"),
            home.join(".steam/debian-installation"),
            home.join(".local/share/Steam"),
            home.join(".local/share/steam"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
        ];
        for steam_root in steam_roots {
            roots.push(steam_root.join("compatibilitytools.d"));
            roots.push(steam_root.join("steamapps/common"));
            roots.extend(
                steam_library_roots(&steam_root)
                    .into_iter()
                    .flat_map(|library| {
                        [
                            library.join("compatibilitytools.d"),
                            library.join("steamapps/common"),
                        ]
                    }),
            );
        }

        // Native and Flatpak Heroic installations keep downloaded
        // compatibility tools below these config roots. Older releases used
        // both `wine` and `proton` directory names.
        roots.extend([
            home.join(".config/heroic/tools/wine"),
            home.join(".config/heroic/tools/proton"),
            home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/tools/wine"),
            home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/tools/proton"),
        ]);
    }
    for steam_root in [
        PathBuf::from("/usr/share/steam"),
        PathBuf::from("/usr/lib/steam"),
        PathBuf::from("/usr/local/share/steam"),
        PathBuf::from("/opt/steam"),
    ] {
        roots.push(steam_root.join("compatibilitytools.d"));
        roots.push(steam_root.join("steamapps/common"));
    }
    roots
}

fn steam_library_roots(steam_root: &Path) -> Vec<PathBuf> {
    let manifest_paths = [
        steam_root.join("steamapps/libraryfolders.vdf"),
        steam_root.join("config/libraryfolders.vdf"),
    ];
    let mut libraries = Vec::new();
    for manifest in manifest_paths {
        let Ok(contents) = fs::read_to_string(manifest) else {
            continue;
        };
        for line in contents.lines() {
            if !line.contains("\"path\"") {
                continue;
            }
            let Some(path) = line.split('"').nth(3) else {
                continue;
            };
            let path = PathBuf::from(path);
            if path.is_dir() {
                libraries.push(path);
            }
        }
    }
    libraries.sort();
    libraries.dedup();
    libraries
}

fn steam_install_path_for_runtime(runtime: &Path) -> PathBuf {
    // Steam Proton installations live below either steamapps/common or
    // compatibilitytools.d. Walk upward so custom Steam library locations
    // work without requiring a hard-coded home-directory layout.
    for ancestor in runtime.ancestors() {
        if ancestor.join("steamapps").is_dir() {
            return ancestor.to_path_buf();
        }
    }

    let home = BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    [
        home.join(".steam/steam"),
        home.join(".local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ]
    .into_iter()
    .find(|path| path.join("steamapps").is_dir())
    .unwrap_or_else(|| home.join(".steam/steam"))
}

fn find_on_path(executable: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(executable))
        .find(|path| path.is_file())
}

fn validate_executable(path: &Path) -> (bool, Option<String>) {
    if !path.is_file() {
        return (false, Some("Executable file is missing".to_string()));
    }
    match Command::new(path).arg("--version").output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let text = if text.is_empty() {
                String::from_utf8_lossy(&output.stderr).trim().to_string()
            } else {
                text
            };
            (true, (!text.is_empty()).then_some(text))
        }
        Ok(output) => (
            false,
            Some(format!("Runtime exited with status {}", output.status)),
        ),
        Err(error) => (false, Some(error.to_string())),
    }
}

pub fn validate_runtime_installation(installation: &RuntimeInstallation) -> RuntimeInstallation {
    let (available, validation_message) = match installation.kind {
        // Proton's `proton --version` entry point is not a standalone version
        // command. It initializes Steam's compatibility environment and can
        // exit with status 1 when called outside a game launch. Validate the
        // runtime layout instead, like Heroic's runtime manager does.
        RuntimeKind::Proton => validate_proton_installation(installation),
        _ => validate_executable(Path::new(&installation.executable_path)),
    };
    RuntimeInstallation {
        version: installation.version.clone().or_else(|| {
            (installation.kind != RuntimeKind::Proton)
                .then(|| runtime_version(Path::new(&installation.executable_path)))
                .flatten()
        }),
        available,
        validation_message,
        ..installation.clone()
    }
}

fn validate_proton_installation(installation: &RuntimeInstallation) -> (bool, Option<String>) {
    let executable = Path::new(&installation.executable_path);
    if !executable.is_file() {
        return (false, Some("Proton launcher is missing".to_string()));
    }
    if !executable.is_absolute() {
        return (
            false,
            Some("Proton launcher path is not absolute".to_string()),
        );
    }
    let has_runtime_metadata = executable.parent().is_some_and(|root| {
        root.join("toolmanifest.vdf").is_file() || root.join("compatibilitytool.vdf").is_file()
    });
    if !has_runtime_metadata && installation.source != "PATH" {
        return (
            false,
            Some("Proton runtime metadata is missing".to_string()),
        );
    }
    (true, Some("Proton runtime is ready".to_string()))
}

fn runtime_version(path: &Path) -> Option<String> {
    let output = Command::new(path).arg("--version").output().ok()?;
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    };
    first_version_line(&text)
}

fn first_version_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| {
            if line.is_empty() {
                return false;
            }
            let normalized = line.to_ascii_lowercase();
            // Proton's --version entry point initializes ProtonFixes and can
            // emit diagnostics instead of a version when no game prefix is
            // present. Those diagnostics must not become the displayed
            // runtime version.
            !normalized.starts_with("protonfixes[")
                && !normalized.starts_with("proton: no compat data path")
                && !normalized.contains("skipping fix execution")
        })
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_is_native_and_empty() {
        let profile = LaunchProfile::default();
        assert_eq!(profile.runtime, RuntimeKind::Native);
        assert!(profile.arguments.is_empty());
    }

    #[test]
    fn missing_executable_is_reported_before_spawn() {
        let profile = LaunchProfile {
            executable_path: "/definitely/missing/fit-launcher-test".into(),
            ..Default::default()
        };
        assert!(matches!(
            prepare_launch(&profile),
            Err(RuntimeError::ExecutableMissing(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn process_stop_terminates_the_runtime_group() {
        let manager = RuntimeManager::default();
        let profile = LaunchProfile {
            executable_path: "/usr/bin/sleep".into(),
            arguments: vec!["30".into()],
            ..Default::default()
        };
        if !Path::new(&profile.executable_path).is_file() {
            return;
        }
        let process = manager.launch(&profile).expect("launch sleep probe");
        assert!(manager.stop(process.pid, true).expect("stop sleep probe"));
        assert!(manager.list().expect("list processes").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn duplicate_game_launch_is_rejected() {
        let manager = RuntimeManager::default();
        let profile = LaunchProfile {
            game_id: Some("duplicate-game".into()),
            executable_path: "/usr/bin/sleep".into(),
            arguments: vec!["30".into()],
            ..Default::default()
        };
        if !Path::new(&profile.executable_path).is_file() {
            return;
        }
        let process = manager.launch(&profile).expect("launch duplicate probe");
        assert!(matches!(
            manager.launch(&profile),
            Err(RuntimeError::AlreadyRunning(id)) if id == "duplicate-game"
        ));
        assert!(
            manager
                .stop(process.pid, true)
                .expect("stop duplicate probe")
        );
    }

    #[test]
    fn diagnostics_redact_sensitive_arguments_and_logs() {
        let command = redact_command_parts(&[
            "game".into(),
            "--token".into(),
            "secret-value".into(),
            "api_key=another-secret".into(),
            "--safe".into(),
        ]);
        assert_eq!(
            command,
            vec![
                "game",
                "--token",
                "<redacted>",
                "api_key=<redacted>",
                "--safe"
            ]
        );
        assert_eq!(
            redact_text("Authorization: Bearer abc123 mode=debug"),
            "Authorization: <redacted> <redacted> mode=debug"
        );
    }

    #[test]
    fn managed_runtime_directory_is_scanned_for_proton() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-managed-runtime-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let proton_root = root.join("Proton-GE");
        std::fs::create_dir_all(&proton_root).expect("create managed runtime");
        let proton = proton_root.join("proton");
        std::fs::write(&proton, b"#!/bin/sh\n").expect("create proton marker");

        let found = discover_runtimes_with_directory(Some(&root));
        assert!(found.iter().any(|runtime| {
            runtime.kind == RuntimeKind::Proton
                && runtime.executable_path == proton.display().to_string()
                && runtime.source == root.display().to_string()
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn steam_compatibility_tool_metadata_marks_proton_ready() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-compatibility-tool-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create compatibility tool root");
        let proton = root.join("proton");
        std::fs::write(&proton, b"#!/bin/sh\n").expect("create proton marker");
        std::fs::write(
            root.join("compatibilitytool.vdf"),
            b"\"compatibilitytools\" {}",
        )
        .expect("create metadata");

        let installation = RuntimeInstallation {
            id: "test-proton".into(),
            kind: RuntimeKind::Proton,
            name: "Test Proton".into(),
            version: None,
            root_path: Some(root.display().to_string()),
            executable_path: proton.display().to_string(),
            source: root.display().to_string(),
            available: true,
            validation_message: None,
        };
        assert!(validate_runtime_installation(&installation).available);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn proton_launch_uses_umu_or_the_run_subcommand() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-proton-command-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create command test root");
        let runtime = root.join("proton");
        let executable = root.join("game.exe");
        std::fs::write(&runtime, b"runtime").expect("create runtime marker");
        std::fs::write(&executable, b"game").expect("create game marker");

        let profile = LaunchProfile {
            executable_path: executable.display().to_string(),
            runtime: RuntimeKind::Proton,
            runtime_path: Some(runtime.display().to_string()),
            prefix_path: Some(root.join("prefix").display().to_string()),
            ..Default::default()
        };
        let prepared = prepare_launch(&profile).expect("prepare Proton launch");
        let args = prepared
            .command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if find_on_path("umu-run").is_some() {
            assert_eq!(
                args.first().map(String::as_str),
                Some(executable.to_string_lossy().as_ref())
            );
        } else {
            assert_eq!(args.first().map(String::as_str), Some("run"));
            assert_eq!(
                args.get(1).map(String::as_str),
                Some(executable.to_string_lossy().as_ref())
            );
        }
        let env = prepared
            .command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|value| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect::<HashMap<_, _>>();
        assert_eq!(
            env.get("STEAM_COMPAT_DATA_PATH"),
            Some(&root.join("prefix").display().to_string())
        );
        let expected_steam_path = steam_install_path_for_runtime(&runtime)
            .display()
            .to_string();
        assert_eq!(
            env.get("STEAM_COMPAT_CLIENT_INSTALL_PATH"),
            Some(&expected_steam_path)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_version_uses_the_first_non_empty_line() {
        assert_eq!(
            first_version_line(" \nWine 11.22\nadditional details\n"),
            Some("Wine 11.22".to_string())
        );
    }

    #[test]
    fn runtime_version_ignores_proton_startup_diagnostics() {
        assert_eq!(
            first_version_line(
                "ProtonFixes[123] WARN: Skipping fix execution. Execution conditions are not satisfied.\nProton: No compat data path?\n"
            ),
            None
        );
    }

    #[test]
    fn ge_proton_download_selects_the_host_architecture() {
        let assets = vec![
            GithubAsset {
                name: "GE-Proton11-15-aarch64.tar.gz".into(),
                browser_download_url: "aarch64".into(),
                size: 0,
            },
            GithubAsset {
                name: "GE-Proton11-15-x86_64.tar.gz".into(),
                browser_download_url: "x86_64".into(),
                size: 0,
            },
        ];

        assert_eq!(
            select_ge_proton_asset(&assets, "x86_64")
                .map(|asset| asset.browser_download_url.as_str()),
            Some("x86_64")
        );
        assert_eq!(
            select_ge_proton_asset(&assets, "aarch64")
                .map(|asset| asset.browser_download_url.as_str()),
            Some("aarch64")
        );
    }
}
