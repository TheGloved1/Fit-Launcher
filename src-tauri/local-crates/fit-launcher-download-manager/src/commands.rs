use crate::{manager::DownloadManager, types::*};
use fit_launcher_ddl::DirectLink;
use fit_launcher_scraping::structs::Game;
#[cfg(windows)]
use fit_launcher_ui_automation::controller_manager::ControllerManager;
use fit_launcher_ui_automation::{
    InstallationError, api::InstallationManager, errors::ExtractError, extract_archive,
};
use specta::specta;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::State;
#[cfg(windows)]
use tracing::error;
use tracing::info;
use uuid::Uuid;

const SETUP_EXECUTABLE_NAMES: [&str; 3] = ["setup.exe", "setup-fixed-ost.exe", "setup-FIXED.exe"];

fn is_setup_executable(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            SETUP_EXECUTABLE_NAMES
                .iter()
                .any(|candidate| name.eq_ignore_ascii_case(candidate))
        })
}

fn find_setup_in(directory: &Path) -> Option<PathBuf> {
    let mut stack = vec![(directory.to_path_buf(), 0_u8)];
    while let Some((directory, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if is_setup_executable(&path) {
                return Some(path);
            }
        }
    }
    None
}

/// Resolve setup only from files owned by this download. Canonicalization keeps
/// a stale or malicious aria2 path from selecting an executable outside the
/// configured download root.
fn resolve_job_setup(job: &Job) -> Option<PathBuf> {
    let root = job.metadata.target_path.canonicalize().ok()?;
    let mut candidates = Vec::new();
    if let Some(setup) = find_setup_in(&job.job_path) {
        candidates.push(setup);
    }
    if let Some(status) = &job.status {
        candidates.extend(
            status
                .per_file
                .values()
                .flat_map(|file_status| &file_status.files)
                .filter(|file| file.selected)
                .map(|file| PathBuf::from(&file.path))
                .filter(|path| is_setup_executable(path)),
        );
    }

    candidates.into_iter().find_map(|candidate| {
        let resolved = candidate.canonicalize().ok()?;
        (resolved.is_file() && resolved.starts_with(&root)).then_some(resolved)
    })
}

#[tauri::command]
#[specta]
pub async fn dm_all_jobs(dm: State<'_, Arc<DownloadManager>>) -> Result<Vec<Job>, String> {
    Ok(dm.all_jobs().await)
}

#[tauri::command]
#[specta]
pub async fn dm_add_ddl_job(
    dm: State<'_, Arc<DownloadManager>>,
    files: Vec<DirectLink>,
    target: String,
    game: Game,
    installer_runtime: Option<InstallerRuntimeOverride>,
) -> Result<JobId, String> {
    let path = std::path::PathBuf::from(target);
    let job_id = dm
        .add_ddl_job(files, path, game, installer_runtime)
        .await
        .map_err(|e| e.to_string())?;

    // Only register download for early UAC if auto-install is enabled
    #[cfg(windows)]
    {
        let settings = fit_launcher_config::commands::get_installation_settings();
        if settings.auto_install
            && let Ok(uuid) = Uuid::parse_str(&job_id)
            && let Err(e) = ControllerManager::global().register_download(uuid)
        {
            error!("Failed to register download with controller: {}", e);
        }
    }

    Ok(job_id)
}

#[tauri::command]
#[specta]
pub async fn dm_add_torrent_job(
    dm: State<'_, Arc<DownloadManager>>,
    magnet: String,
    files_list: Vec<usize>,
    target: String,
    game: Game,
    installer_runtime: Option<InstallerRuntimeOverride>,
) -> Result<JobId, String> {
    let path = std::path::PathBuf::from(target);
    let job_id = dm
        .add_torrent_job(magnet, files_list, path, game, installer_runtime)
        .await
        .map_err(|e| e.to_string())?;

    // Only register download for early UAC if auto-install is enabled
    #[cfg(windows)]
    {
        let settings = fit_launcher_config::commands::get_installation_settings();
        if settings.auto_install
            && let Ok(uuid) = Uuid::parse_str(&job_id)
            && let Err(e) = ControllerManager::global().register_download(uuid)
        {
            error!("Failed to register download with controller: {}", e);
        }
    }

    Ok(job_id)
}

#[tauri::command]
#[specta]
pub async fn dm_pause(dm: State<'_, Arc<DownloadManager>>, job_id: String) -> Result<(), String> {
    dm.pause(&job_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
#[specta]
pub async fn dm_resume(dm: State<'_, Arc<DownloadManager>>, job_id: String) -> Result<(), String> {
    dm.resume(&job_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
#[specta]
pub async fn dm_remove(
    dm: State<'_, Arc<DownloadManager>>,
    job_id: String,
    delete_files: bool,
) -> Result<(), String> {
    dm.remove(&job_id, delete_files)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta]
pub async fn dm_save_now(dm: State<'_, Arc<DownloadManager>>) -> Result<(), String> {
    dm.save_now().await.map_err(|e| e.to_string())
}

#[tauri::command]
#[specta]
pub async fn dm_load_from_disk(dm: State<'_, Arc<DownloadManager>>) -> Result<(), String> {
    dm.load_from_disk().await.map_err(|e| e.to_string())
}

#[tauri::command]
#[specta]
pub async fn dm_run_automate_setup_install(
    state: tauri::State<'_, InstallationManager>,
    app_handle: tauri::AppHandle,
    job: Job,
) -> Result<Uuid, InstallationError> {
    info!(
        "Starting installation process for: {}",
        &job.metadata.game_title
    );
    // Parse the download ID if valid UUID, otherwise None (though it should be valid for our downloads)
    let download_id = Uuid::parse_str(&job.id).ok();
    let setup_path = resolve_job_setup(&job).ok_or_else(|| {
        InstallationError::IOError(format!(
            "Setup executable was not found in the downloaded files for {}",
            job.metadata.game_title
        ))
    })?;
    let id = state
        .create_job(
            job.game,
            job.job_path,
            download_id,
            Some(setup_path),
            job.installer_runtime
                .map(|runtime| (runtime.kind, PathBuf::from(runtime.executable_path))),
        )
        .await;

    let manager = state.inner().clone();

    // The Linux installer path is async and moves its process waits into its
    // own blocking workers. Schedule it directly on Tauri's runtime instead
    // of entering a Tokio runtime from a blocking thread.
    tauri::async_runtime::spawn(async move {
        manager.start_job(id, app_handle).await;
    });

    Ok(id)
}

#[tauri::command]
#[specta]
pub async fn dm_clean_job(
    state: tauri::State<'_, InstallationManager>,
    _dm: State<'_, Arc<DownloadManager>>,
    _job_id: String,
    installation_id: Uuid,
) -> Result<(), InstallationError> {
    // Download removal/cleanup is an explicit frontend policy. This command
    // only releases the completed installation job; previously it deleted the
    // download even when auto-clean was disabled.
    state.remove(installation_id).await;

    Ok(())
}

#[tauri::command]
#[specta]
pub async fn dm_extract_and_install(
    manager: tauri::State<'_, InstallationManager>,
    app_handle: tauri::AppHandle,
    job: Job,
    auto_clean: bool,
) -> Result<Uuid, ExtractError> {
    let list = job.job_path.read_dir()?;
    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();

    for entry in list.flatten() {
        if entry
            .metadata()
            .map_err(|e| InstallationError::IOError(e.to_string()))?
            .is_dir()
        {
            continue;
        }

        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".rar") {
            continue;
        }

        let group = name.split_once(".part").map(|(g, _)| g).unwrap_or(&name);
        groups.entry(group.into()).or_default().push(entry.path());
    }

    for paths in groups.values_mut() {
        // pick a random path is fine,`extract_archive` computes
        // first archive name internally
        if let Some(first) = paths.first() {
            info!("Extracting {first:?} in-place...");
            extract_archive(first)?;
        }
    }

    if auto_clean {
        let mut set = tokio::task::JoinSet::new();
        for rar in groups.into_values().flatten() {
            set.spawn(tokio::fs::remove_file(rar));
        }
        set.join_all().await;
    }

    // Parse the download ID if valid UUID
    let download_id = Uuid::parse_str(&job.id).ok();
    let setup_path = resolve_job_setup(&job).ok_or_else(|| {
        InstallationError::IOError(format!(
            "Setup executable was not found after extracting {}",
            job.metadata.game_title
        ))
    })?;
    let id = manager
        .create_job(
            job.game,
            job.job_path.clone(),
            download_id,
            Some(setup_path),
            job.installer_runtime
                .map(|runtime| (runtime.kind, PathBuf::from(runtime.executable_path))),
        )
        .await;

    let manager_clone = manager.inner().clone();
    tauri::async_runtime::spawn(async move {
        manager_clone.start_job(id, app_handle).await;
    });

    Ok(id)
}

#[cfg(test)]
mod setup_resolution_tests {
    use super::*;

    #[test]
    fn recursively_finds_supported_setup_names() {
        let base = std::env::temp_dir().join(format!("fit-setup-test-{}", Uuid::new_v4()));
        let nested = base.join("Torrent Root").join("redist");
        std::fs::create_dir_all(&nested).unwrap();
        let expected = nested.join("Setup-FIXED.exe");
        std::fs::write(&expected, []).unwrap();

        let found = find_setup_in(&base);
        std::fs::remove_dir_all(&base).unwrap();

        assert_eq!(found, Some(expected));
    }

    #[test]
    fn setup_name_matching_is_case_insensitive() {
        assert!(is_setup_executable(Path::new("/downloads/SETUP.EXE")));
        assert!(is_setup_executable(Path::new(
            "/downloads/setup-fixed-ost.EXE"
        )));
        assert!(!is_setup_executable(Path::new("/downloads/game.exe")));
    }
}
