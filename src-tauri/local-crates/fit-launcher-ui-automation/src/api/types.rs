use std::io::Read;
use std::path::PathBuf;

#[cfg(windows)]
use fit_launcher_scraping::db::extract_slug;
use fit_launcher_scraping::structs::Game;
use tauri::async_runtime::spawn_blocking;
use tokio_util::sync::CancellationToken;
use tracing::error;
use uuid::Uuid;

use crate::InstallationError;
use crate::backend::{InstallationRequest, prepare_installation};

const INSTALLER_LOG_LIMIT: usize = 64 * 1024;

fn collect_installer_output<R: Read + Send + 'static>(
    mut reader: R,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut output = Vec::with_capacity(INSTALLER_LOG_LIMIT.min(8192));
        let mut buffer = [0_u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(bytes_read) => {
                    let remaining = INSTALLER_LOG_LIMIT.saturating_sub(output.len());
                    output.extend_from_slice(&buffer[..bytes_read.min(remaining)]);
                    if output.len() >= INSTALLER_LOG_LIMIT {
                        break;
                    }
                }
            }
        }
        fit_launcher_runtime::redact_text(&String::from_utf8_lossy(&output))
    })
}

#[derive(Clone)]
pub struct InstallationJob {
    pub id: Uuid,
    /// The original download ID from the download manager.
    /// Used to clean up pending_downloads when installation starts.
    pub download_id: Option<Uuid>,
    pub cancel_emitter: CancellationToken,
    pub game: Game,
    pub path: PathBuf,
}

impl InstallationJob {
    fn find_portable_executable(&self) -> Option<PathBuf> {
        let mut stack = vec![(self.path.clone(), 0_u8)];
        let mut candidates = Vec::new();
        while let Some((directory, depth)) = stack.pop() {
            if depth > 3 {
                continue;
            }
            for entry in std::fs::read_dir(directory).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push((path, depth + 1));
                    continue;
                }
                let is_windows_executable = path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
                #[cfg(unix)]
                let is_native_executable =
                    std::os::unix::fs::PermissionsExt::mode(&entry.metadata().ok()?.permissions())
                        & 0o111
                        != 0;
                #[cfg(not(unix))]
                let is_native_executable = false;
                if is_windows_executable || is_native_executable {
                    let name = path
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_lowercase();
                    if !["setup", "install", "unins", "uninstall", "update"]
                        .iter()
                        .any(|excluded| name.contains(excluded))
                    {
                        candidates.push(path);
                    }
                }
            }
        }
        candidates
            .sort_by_key(|path| std::cmp::Reverse(path.metadata().map(|m| m.len()).unwrap_or(0)));
        candidates.into_iter().next()
    }

    /// returns relative path from game installation directory,
    /// to the game main executable or the launcher.
    pub async fn find_main_executable(&self) -> Option<String> {
        let setup = self.setup_executable_path();

        let result: Result<anyhow::Result<_>, _> = spawn_blocking(move || {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .create(false)
                .open(&setup)?;
            let inno = inno::Inno::new(file).inspect_err(|e| {
                error!("failed to parse {setup:?}: {e}");
            })?;

            let icon = inno
                .icons()
                .iter()
                .filter(|icon| {
                    icon.name()
                        .is_some_and(|name| name.starts_with("{commondesktop}"))
                })
                .filter_map(|icon| icon.file())
                .next();
            let run = inno
                .run_entries()
                .iter()
                .filter(|entry| {
                    entry
                        .description()
                        .is_some_and(|desc| desc.starts_with("{cm:LaunchProgram,"))
                })
                .filter_map(|entry| entry.name())
                .next();

            Ok(icon.or(run).map(|s| s.replace("{app}\\", "")))
        })
        .await;

        result.ok().and_then(|res| res.ok()).and_then(|path| path)
    }

    pub fn setup_executable_path(&self) -> PathBuf {
        let mut setup_executable_path = self.path.join("setup.exe");

        for fixed in ["setup-fixed-ost.exe", "setup-FIXED.exe"] {
            let fixed_setup = self.path.join(fixed);
            if fixed_setup.exists() {
                setup_executable_path = fixed_setup;
            }
        }

        setup_executable_path
    }

    #[cfg_attr(not(windows), allow(unused))]
    pub async fn auto_installation(
        &self,
        app_handle: tauri::AppHandle,
        id: Uuid,
    ) -> Result<(), crate::InstallationError> {
        let prepared_plan = prepare_installation(&InstallationRequest {
            source_path: self.path.to_string_lossy().into_owned(),
            destination_path: None,
            prefix_path: None,
        })
        .map_err(|error| InstallationError::IOError(error.to_string()))?;
        tracing::info!(
            backend = ?prepared_plan.backend,
            installer = ?prepared_plan.installer_path,
            candidates = prepared_plan.candidate_paths.len(),
            "Prepared installation backend"
        );
        #[cfg(target_os = "windows")]
        {
            use std::time::Duration;
            use tauri::Emitter;
            use tracing::{error, info, warn};

            use crate::controller_client::{ControllerCommand, ControllerEvent, InstallOptions};
            use crate::controller_manager::{ControllerManager, QueuedInstallJob};
            use fit_launcher_config::commands::get_installation_settings;

            let setup_path = self.setup_executable_path();
            info!("Setup path: {}", setup_path.display());

            // Install path: user's install folder (parent of download folder) + game slug
            // Download folder is UUID to avoid unicode issues, but install folder uses slug
            let slug = extract_slug(&self.game.href);
            let install_folder = self.path.parent().unwrap_or(&self.path);
            let install_path = install_folder.join(&slug).to_string_lossy().to_string();

            info!("Install path: {}", install_path);

            // Get installation settings
            let settings = get_installation_settings();
            let options = InstallOptions {
                two_gb_limit: settings.two_gb_limit,
                install_directx: settings.directx_install,
                install_vcredist: settings.microsoftcpp_install,
            };

            let job_id_str = id.to_string();
            let manager = ControllerManager::global();

            // 1. Queue the installation
            let queued_job = QueuedInstallJob {
                job_id: id,
                download_id: self.download_id,
                slug: slug.clone(),
                setup_path: setup_path.clone(),
                install_path: install_path.clone(),
                options: options.clone(),
            };

            if let Err(e) = manager.queue_install(queued_job) {
                error!("Failed to queue install: {}", e);
                return Err(crate::InstallationError::IOError(e));
            }

            // Notify frontend that queue state changed (download moved to install queue)
            let _ = app_handle.emit("install::queue::changed", ());

            // 2. Wait for our turn
            let cancel_token = self.cancel_emitter.clone();
            loop {
                if cancel_token.is_cancelled() {
                    info!("Installation cancelled while in queue");
                    let _ = manager.cancel_download(id);
                    return Err(crate::InstallationError::IOError("Cancelled".to_string()));
                }

                match manager.take_next_job_if_match(id) {
                    Ok(true) => {
                        info!("It is our turn to install!");
                        break;
                    }
                    Ok(false) => {
                        // Not our turn or busy, wait
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    Err(e) => {
                        error!("Error checking queue: {}", e);
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }

            // 3. Start Installation (we are now the 'current_install')
            // Ensure controller is running (reusing existing if alive)
            if let Err(e) = manager.ensure_running() {
                let _ = manager.complete_current_install();
                return Err(crate::InstallationError::IOError(format!(
                    "Failed to start controller: {}",
                    e
                )));
            }

            // Send Start command
            if let Err(e) = manager.send_command(&ControllerCommand::StartInstall {
                job_id: job_id_str.clone(),
                setup_path: setup_path.to_string_lossy().to_string(),
                install_path: install_path.clone(),
                options,
            }) {
                let _ = manager.complete_current_install();
                let _ = manager.shutdown_if_idle();
                return Err(crate::InstallationError::IOError(format!(
                    "Failed to send start command: {}",
                    e
                )));
            }

            info!("Installation command sent, monitoring events...");

            // Emit hook started event for frontend
            let _ = app_handle.emit(
                "setup::hook::started",
                serde_json::json!({ "id": job_id_str.clone(), "success": true }),
            );

            // Monitor events and emit to Tauri
            let mut success = false;
            let mut install_path_received: Option<String> = None;

            // Idle timeout detection - if no events for 60s, installation is frozen
            let mut last_event_time = std::time::Instant::now();
            let idle_timeout = Duration::from_secs(60);

            loop {
                // Check for cancellation
                if cancel_token.is_cancelled() {
                    info!("Installation cancelled by user");
                    let _ = manager.send_command(&ControllerCommand::CancelInstall {
                        job_id: job_id_str.clone(),
                    });
                    // We don't break immediately, we wait for Completed/Error event from controller handling cancel
                    // But if controller is stuck, we might need to force break.
                    // For now, let's assume controller responds to cancel.
                }

                // Check for idle timeout (frozen installer)
                if last_event_time.elapsed() > idle_timeout {
                    error!("Installation appears frozen (no events for 60s), aborting...");
                    let _ = manager.send_command(&ControllerCommand::CancelInstall {
                        job_id: job_id_str.clone(),
                    });
                    let _ = app_handle.emit(
                        "setup::progress::error",
                        "Installation appears frozen and was aborted",
                    );
                    break;
                }

                // Take client out to avoid holding mutex during blocking I/O
                // This prevents other operations (queue_install, etc) from being blocked
                let taken_client = manager.take_client();
                let recv_result = match taken_client {
                    Ok(Some(mut client)) => {
                        // Do blocking recv in spawn_blocking without holding the manager's mutex
                        let res = tokio::task::spawn_blocking(move || {
                            let result = client.recv_timeout(Duration::from_millis(500));
                            (client, result)
                        })
                        .await
                        .map_err(|e| format!("spawn_blocking error: {}", e));

                        match res {
                            Ok((client_back, result)) => {
                                // Put client back regardless of recv result
                                let _ = manager.put_client(client_back);
                                result.map_err(|e| e.to_string())
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Ok(None) => Err("Controller not connected".to_string()),
                    Err(e) => Err(e),
                };

                match recv_result {
                    Ok(Some(event)) => {
                        // Reset idle timer on any event
                        last_event_time = std::time::Instant::now();

                        match &event {
                            ControllerEvent::Progress { job_id, percent }
                                if *job_id == job_id_str =>
                            {
                                let _ = app_handle.emit("setup::progress::percent", percent);
                            }
                            ControllerEvent::Phase { job_id, phase } if *job_id == job_id_str => {
                                let _ = app_handle
                                    .emit("setup::progress::phase", format!("{:?}", phase));
                            }
                            ControllerEvent::File { job_id, path } if *job_id == job_id_str => {
                                let _ = app_handle.emit("setup::progress::file", path);
                            }
                            ControllerEvent::GameTitle { job_id, title }
                                if *job_id == job_id_str =>
                            {
                                let _ = app_handle.emit("setup::progress::title", title);
                            }
                            ControllerEvent::Completed {
                                job_id,
                                success: ok,
                                install_path,
                                error,
                            } if *job_id == job_id_str => {
                                success = *ok;
                                install_path_received = install_path.clone();
                                if success {
                                    info!("Installation completed successfully");
                                    let _ =
                                        app_handle.emit("setup::progress::finished", &install_path);
                                } else {
                                    let msg = error.as_deref().unwrap_or("Unknown error");
                                    error!("Installation failed: {}", msg);
                                    let _ = app_handle.emit("setup::progress::error", msg);
                                }
                                break;
                            }
                            ControllerEvent::Error { job_id, message }
                                if job_id.as_deref() == Some(&job_id_str) || job_id.is_none() =>
                            {
                                error!("Controller error: {}", message);
                                let _ = app_handle.emit("setup::progress::error", message);
                                break;
                            }
                            ControllerEvent::ShuttingDown => {
                                info!("Controller shutting down unexpectedly");
                                break;
                            }
                            _ => {}
                        }
                    }
                    Ok(None) => {
                        // Timeout, continue loop
                    }
                    Err(e) => {
                        error!("Controller connection error: {:#}", e);
                        break;
                    }
                }
            }

            // Cleanup
            let _ = manager.complete_current_install();
            let _ = manager.shutdown_if_idle(); // Will kill process if no other jobs in queue

            // Post-installation finalization: find main executable
            if success && let Some(ref path) = install_path_received {
                info!("Finalizing installation: locating main executable...");
                // We run this async block logic here as before
                if let Some(exe_path) = self.find_main_executable().await {
                    // Note: find_main_executable is async on &self
                    info!("Main executable found: {}", exe_path);
                    let full_exe_path = format!("{}\\{}", path, exe_path);
                    let _ = app_handle.emit("setup::progress::executable", &full_exe_path);
                } else {
                    warn!("Could not locate main executable");
                }
            }

            // Emit hook stopped event for frontend
            let _ = app_handle.emit(
                "setup::hook::stopped",
                serde_json::json!({
                    "id": job_id_str,
                    "success": success,
                    "install_path": install_path_received.clone()
                }),
            );

            if success {
                Ok(())
            } else if cancel_token.is_cancelled() {
                Err(crate::InstallationError::IOError(
                    "Installation was cancelled".to_string(),
                ))
            } else {
                Err(crate::InstallationError::IOError(
                    "Installation did not complete successfully".to_string(),
                ))
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            use tauri::Emitter;
            use tracing::info;

            let job_id = id.to_string();
            let cancel_token = self.cancel_emitter.clone();
            let _ = app_handle.emit(
                "setup::hook::started",
                serde_json::json!({ "id": job_id, "success": true }),
            );

            if let Some(installer) = prepared_plan.installer_path.as_deref().map(PathBuf::from) {
                let wine = fit_launcher_runtime::discover_runtimes()
                    .into_iter()
                    .find(|runtime| runtime.kind == fit_launcher_runtime::RuntimeKind::Wine)
                    .ok_or_else(|| {
                        InstallationError::IOError(
                            "Windows installer detected, but Wine was not found on PATH"
                                .to_string(),
                        )
                    })?;
                let prefix = fit_launcher_runtime::default_prefix_path(&id.to_string())
                    .ok_or_else(|| {
                        InstallationError::IOError(
                            "Unable to determine Wine prefix path".to_string(),
                        )
                    })?;
                fit_launcher_runtime::initialize_prefix(&prefix)
                    .map_err(|error| InstallationError::IOError(error.to_string()))?;
                let profile = fit_launcher_runtime::LaunchProfile {
                    executable_path: installer.to_string_lossy().into_owned(),
                    runtime: fit_launcher_runtime::RuntimeKind::Wine,
                    runtime_path: Some(wine.executable_path),
                    prefix_path: Some(prefix.to_string_lossy().into_owned()),
                    working_directory: installer
                        .parent()
                        .map(|path| path.to_string_lossy().into_owned()),
                    ..Default::default()
                };
                let mut child = fit_launcher_runtime::launch_with_output(&profile)
                    .map_err(|error| InstallationError::IOError(error.to_string()))?;
                let _ = app_handle.emit("setup::progress::wine_installer", &child.id());
                let stdout_reader = child.stdout.take().map(collect_installer_output);
                let stderr_reader = child.stderr.take().map(collect_installer_output);
                let cancel_for_installer = cancel_token.clone();
                let installer_result = tokio::task::spawn_blocking(move || {
                    loop {
                        if cancel_for_installer.is_cancelled() {
                            let _ = fit_launcher_runtime::terminate_child_process(&mut child, true);
                            break Ok(None);
                        }
                        match child.try_wait() {
                            Ok(Some(status)) => break Ok(Some(status)),
                            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(200)),
                            Err(error) => break Err(error),
                        }
                    }
                    .map(|status| {
                        let stdout = stdout_reader
                            .and_then(|reader| reader.join().ok())
                            .unwrap_or_default();
                        let stderr = stderr_reader
                            .and_then(|reader| reader.join().ok())
                            .unwrap_or_default();
                        let output = [stdout, stderr]
                            .into_iter()
                            .filter(|text| !text.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n");
                        (status, output)
                    })
                })
                .await
                .map_err(|error| InstallationError::IOError(error.to_string()))?
                .map_err(|error| InstallationError::IOError(error.to_string()))?;
                let (status, installer_output) = installer_result;
                if !installer_output.is_empty() {
                    let _ = app_handle.emit("setup::progress::installer_log", &installer_output);
                    tracing::info!(output = %installer_output, "Wine installer output");
                }
                let Some(status) = status else {
                    return Err(InstallationError::IOError(
                        "Wine installer was cancelled and its process was terminated".to_string(),
                    ));
                };
                if !status.success() {
                    return Err(InstallationError::IOError(format!(
                        "Wine installer exited with {status}"
                    )));
                }
            }

            let executable = prepared_plan
                .candidate_paths
                .first()
                .map(PathBuf::from)
                .or_else(|| self.find_portable_executable())
                .ok_or_else(|| {
                    InstallationError::IOError(
                        "Archive extracted, but no game executable was found".to_string(),
                    )
                })?;
            info!(path = %executable.display(), "Found Linux install executable");
            let executable_path = executable.to_string_lossy().into_owned();
            let _ = app_handle.emit("setup::progress::executable", &executable_path);
            let _ = app_handle.emit(
                "setup::hook::stopped",
                serde_json::json!({
                    "id": id.to_string(),
                    "success": true,
                    "install_path": self.path.to_string_lossy()
                }),
            );
            Ok(())
        }
    }

    pub async fn clean_parts(&self) -> Result<(), crate::InstallationError> {
        #[cfg(target_os = "windows")]
        {
            use tokio::fs;

            let mut attempts = 0;
            let path = self.path.clone();
            loop {
                match fs::remove_dir_all(path.clone()).await {
                    Ok(_) => return Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempts < 20 => {
                        // Folder still locked by Windows

                        use std::time::Duration;
                        attempts += 1;
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    Err(e) => return Err(InstallationError::IOError(e.to_string())),
                }
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            Ok(())
        }
    }
}
