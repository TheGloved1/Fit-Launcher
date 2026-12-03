use anyhow::Result;
use futures::StreamExt;
use lru::LruCache;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use specta::{Type, specta};
use std::{
    collections::HashMap,
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager, State, Window};
use tauri_specta::Event;
use tokio::sync::Mutex;
use tracing::{info, warn};

use fit_launcher_config::client::dns::CUSTOM_DNS_CLIENT;
use fit_launcher_scraping::db;

// Define a shared boolean flag
static STOP_FLAG: AtomicBool = AtomicBool::new(false);

// Proton downloads are cancellable from the Heroic-style action button. Keep
// the flags in a small process-local registry instead of trying to cancel a
// Tauri invoke from JavaScript (which cannot stop an already-running command).
static PROTON_DOWNLOADS: OnceLock<StdMutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();

fn proton_downloads() -> &'static StdMutex<HashMap<String, Arc<AtomicBool>>> {
    PROTON_DOWNLOADS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn proton_download_key(repository: &str, release_tag: &str) -> String {
    format!("{repository}:{release_tag}")
}

/// Forward important frontend diagnostics into the same per-session log as
/// backend tracing. Browser console output is not available in AppImages, so
/// page-load failures must be observable from the app log itself.
#[tauri::command(async)]
#[specta]
pub fn log_frontend_event(level: String, message: String) -> Result<(), String> {
    match level.as_str() {
        "error" => tracing::error!(target: "fit_launcher::frontend", "{message}"),
        "warn" => tracing::warn!(target: "fit_launcher::frontend", "{message}"),
        _ => tracing::info!(target: "fit_launcher::frontend", "{message}"),
    }
    Ok(())
}

#[derive(Clone, serde::Serialize, Type)]
pub struct Payload {
    pub message: String,
}

/// Payload for progressive image loading events
#[derive(Clone, Serialize, Type, Event)]
pub struct GameImageReadyPayload {
    pub game_link: String,
    pub image_url: String,
    pub index: usize,
    pub total: usize,
}

#[derive(Clone, Serialize, Type)]
pub struct ProtonDownloadProgressPayload {
    pub repository: String,
    pub version: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub phase: String,
}

/// Helper function.
async fn check_url_status(url: &str) -> anyhow::Result<bool> {
    let response = CUSTOM_DNS_CLIENT.read().await.head(url).send().await?;
    Ok(response.status().is_success())
}

fn parse_image_links(body: &str, start: usize) -> anyhow::Result<Vec<String>> {
    let document = Html::parse_document(body);
    let mut images = Vec::new();

    for p_index in start..=6 {
        let selector =
            Selector::parse(&format!(".entry-content p:nth-of-type({p_index}) img[src]"))
                .map_err(|_| anyhow::anyhow!("Invalid CSS selector for paragraph {}", p_index))?;

        for element in document.select(&selector) {
            if let Some(src) = element.value().attr("src") {
                images.push(src.to_string());
            }

            if images.len() >= 5 {
                return Ok(images); // Stop once we collect 5 images
            }
        }
    }

    Ok(images)
}

async fn process_image_link(src_link: String) -> Option<String> {
    if !src_link.contains("jpg.240p.") {
        return None;
    }

    let primary_image = src_link.replace("240p", "1080p");
    let fallback_image = primary_image.replace("jpg.1080p.", "");

    let candidates = vec![primary_image, fallback_image];

    let valid_urls: Vec<_> = futures::stream::iter(candidates)
        .map(|url| async move {
            if check_url_status(&url).await.unwrap_or(false) {
                Some(url)
            } else {
                None
            }
        })
        .buffer_unordered(2)
        .filter_map(|x| async move { x })
        .collect()
        .await;

    valid_urls
        .first()
        .map(|url| format!("https://wsrv.nl/?url={}&w=1000&q=80&output=webp", url))
}

async fn scrape_and_emit_images(app_handle: &AppHandle, game_link: &str) -> Result<Vec<String>> {
    if STOP_FLAG.load(Ordering::Relaxed) {
        return Err(anyhow::anyhow!("Cancelled the Event..."));
    }

    let body = CUSTOM_DNS_CLIENT
        .read()
        .await
        .get(game_link)
        .send()
        .await?
        .text()
        .await?;

    let initial_images = parse_image_links(&body, 3)?;
    let total = initial_images.len();

    // Process each image and emit events as they complete for UX
    let processed_images = futures::stream::iter(initial_images.into_iter().enumerate())
        .map(|(index, img_link)| {
            let app_handle = app_handle.clone();
            let game_link = game_link.to_string();

            async move {
                if let Some(url) = process_image_link(img_link).await {
                    let _ = app_handle.emit(
                        "game_images::image_ready",
                        GameImageReadyPayload {
                            game_link,
                            image_url: url.clone(),
                            index,
                            total,
                        },
                    );
                    Some(url)
                } else {
                    None
                }
            }
        })
        .buffer_unordered(8)
        .filter_map(|x| async move { x })
        .collect::<Vec<_>>()
        .await;

    Ok(processed_images)
}

// Cache with a capacity of 100
type ImageCache = Arc<Mutex<LruCache<String, Vec<String>>>>;

#[tauri::command]
#[specta]
pub async fn stop_get_games_images() {
    STOP_FLAG.store(true, Ordering::Relaxed);
}

#[tauri::command]
#[specta]
pub async fn get_games_images(
    app_handle: tauri::AppHandle,
    game_link: String,
    image_cache: State<'_, ImageCache>,
) -> Result<Vec<String>, CustomError> {
    let start = Instant::now();
    info!(target: "fit_launcher::game_detail_images", game_link = %game_link, "image request started");

    let cache_file_path = app_handle
        .path()
        .app_cache_dir()
        .unwrap_or_default()
        .join("game_images_cache.json");

    // Do not hold the shared cache mutex across file I/O. Detail navigation
    // should not queue behind another image request reading the JSON cache.
    let loaded_cache = load_cache_from_file(&cache_file_path).await?;
    let cached_images = {
        let mut cache = image_cache.lock().await;
        for (key, value) in loaded_cache {
            cache.put(key, value);
        }
        cache.get(&game_link).cloned()
    };

    if let Some(image_list) = cached_images {
        if !image_list.is_empty() {
            info!(target: "fit_launcher::game_detail_images", game_link = %game_link, count = image_list.len(), elapsed_ms = start.elapsed().as_millis() as u64, "image cache hit");
            return Ok(image_list);
        }
        warn!(
            "Cached list for '{}' is empty. Fetching anew...",
            &game_link
        );
    }

    if STOP_FLAG.load(Ordering::Relaxed) {
        return Err(anyhow::anyhow!("Scraping cancelled").into());
    }

    // Fetch images with progressive emission
    let lookup_app = app_handle.clone();
    let lookup_link = game_link.clone();
    let cached_game_images = tokio::task::spawn_blocking(move || {
        let conn = db::open_connection(&lookup_app)?;
        let url_hash = db::hash_url(&lookup_link);
        Ok::<_, anyhow::Error>(db::get_game_by_hash(&conn, url_hash)?)
    })
    .await
    .map_err(|error| anyhow::anyhow!("image cache worker failed: {error}"))??;

    let image_srcs = match cached_game_images {
        Some(game) if !game.secondary_images.is_empty() => game.secondary_images,
        _ => scrape_and_emit_images(&app_handle, &game_link).await?,
    };

    {
        let mut cache = image_cache.lock().await;
        cache.put(game_link.clone(), image_srcs.clone());

        let cache_snapshot = cache.clone();
        let path = cache_file_path.clone();
        tokio::spawn(async move {
            let _ = save_cache_to_file(&path, &cache_snapshot).await;
        });
    }

    info!(target: "fit_launcher::game_detail_images", game_link = %game_link, count = image_srcs.len(), elapsed_ms = start.elapsed().as_millis() as u64, "image fetch completed");
    Ok(image_srcs)
}

async fn load_cache_from_file(cache_file_path: &Path) -> Result<HashMap<String, Vec<String>>> {
    if let Ok(data) = tokio::fs::read_to_string(cache_file_path).await
        && let Ok(loaded_cache) = serde_json::from_str::<HashMap<String, Vec<String>>>(&data)
    {
        return Ok(loaded_cache);
    }
    Ok(HashMap::new())
}

async fn save_cache_to_file(
    cache_file_path: &Path,
    cache: &LruCache<String, Vec<String>>,
) -> Result<()> {
    let cache_as_hashmap: HashMap<String, Vec<String>> =
        cache.iter().map(|(k, v)| (k.clone(), v.clone())).collect();

    let cache_data = serde_json::to_string_pretty(&cache_as_hashmap)
        .map_err(|e| anyhow::anyhow!("Failed to serialize cache: {}", e))?;

    tokio::fs::write(cache_file_path, cache_data)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to write cache to file: {}", e))?;

    Ok(())
}
//Always serialize returns...
#[derive(Debug, Serialize, Deserialize)]
pub struct FileContent {
    content: String,
}

#[derive(Debug, Serialize, Type)]
pub struct CustomError {
    message: String,
}

impl fmt::Display for CustomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl Error for CustomError {}

impl From<Box<dyn Error>> for CustomError {
    fn from(error: Box<dyn Error>) -> Self {
        CustomError {
            message: error.to_string(),
        }
    }
}

impl From<anyhow::Error> for CustomError {
    fn from(error: anyhow::Error) -> Self {
        CustomError {
            message: error.to_string(),
        }
    }
}

impl From<std::io::Error> for CustomError {
    fn from(error: std::io::Error) -> Self {
        CustomError {
            message: error.to_string(),
        }
    }
}

#[tauri::command]
#[specta]
pub async fn close_splashscreen(window: Window) {
    // Close splashscreen
    window
        .get_webview_window("splashscreen")
        .expect("no window labeled 'splashscreen' found")
        .close()
        .unwrap();
    // Show main window
    window
        .get_webview_window("main")
        .expect("no window labeled 'main' found")
        .show()
        .unwrap();
}

#[tauri::command]
#[specta]
pub fn open_devtools(app: AppHandle) {
    let webview_window = app.get_webview_window("main").unwrap();
    webview_window.open_devtools();
}

#[tauri::command(async)]
#[specta]
pub fn launch_game_profile(
    app: AppHandle,
    state: State<'_, fit_launcher_runtime::RuntimeManager>,
    profile: fit_launcher_runtime::LaunchProfile,
) -> Result<fit_launcher_runtime::RunningProcess, String> {
    let process = state.launch(&profile).map_err(|error| error.to_string())?;
    let started = process.clone();
    let manager = state.inner().clone();
    let pid = process.pid;
    let _ = app.emit("game::launch::started", &started);
    std::thread::spawn(move || {
        if let Ok(Some(exit)) = manager.wait_for(pid) {
            let _ = app.emit("game::launch::exited", &exit);
        }
    });
    Ok(process)
}

#[tauri::command(async)]
#[specta]
pub fn launch_runtime_helper(
    app: AppHandle,
    state: State<'_, fit_launcher_runtime::RuntimeManager>,
    runtime_path: String,
    prefix_path: String,
    helper: String,
) -> Result<fit_launcher_runtime::RunningProcess, String> {
    if !matches!(helper.as_str(), "winecfg" | "wineboot") {
        return Err("Unsupported runtime helper".to_string());
    }
    let profile = fit_launcher_runtime::LaunchProfile {
        executable_path: runtime_path,
        arguments: vec![helper],
        environment: vec![("WINEPREFIX".to_string(), prefix_path)],
        ..Default::default()
    };
    let process = state.launch(&profile).map_err(|error| error.to_string())?;
    let started = process.clone();
    let manager = state.inner().clone();
    let pid = process.pid;
    let _ = app.emit("game::launch::started", &started);
    std::thread::spawn(move || {
        if let Ok(Some(exit)) = manager.wait_for(pid) {
            let _ = app.emit("game::launch::exited", &exit);
        }
    });
    Ok(process)
}

#[tauri::command]
#[specta]
pub async fn launch_game_by_id(
    app: AppHandle,
    state: State<'_, fit_launcher_runtime::RuntimeManager>,
    game_id: String,
) -> Result<fit_launcher_runtime::RunningProcess, String> {
    let manager = state.inner().clone();
    let game = fit_launcher_library::get_downloaded_games()
        .await
        .into_iter()
        .find(|game| game.game_id == game_id)
        .ok_or_else(|| format!("No installed game found for ID {game_id}"))?;
    let process = manager
        .launch(&game.launch_profile)
        .map_err(|error| error.to_string())?;
    let started = process.clone();
    let pid = process.pid;
    let _ = app.emit("game::launch::started", &started);
    let exit_manager = manager.clone();
    let exit_app = app.clone();
    std::thread::spawn(move || {
        if let Ok(Some(exit)) = exit_manager.wait_for(pid) {
            let _ = exit_app.emit("game::launch::exited", &exit);
        }
    });
    Ok(process)
}

#[tauri::command]
#[specta]
pub async fn prepare_game_launch_diagnostics(game_id: String) -> Result<Vec<String>, String> {
    let game = fit_launcher_library::get_downloaded_games()
        .await
        .into_iter()
        .find(|game| game.game_id == game_id)
        .ok_or_else(|| format!("No installed game found for ID {game_id}"))?;
    fit_launcher_runtime::prepare_launch(&game.launch_profile)
        .map(|prepared| prepared.display_command)
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn discover_runtime_installations() -> Vec<fit_launcher_runtime::RuntimeInstallation> {
    let managed_directory = configured_runtime_directory();
    fit_launcher_runtime::discover_runtimes_with_directory(Some(Path::new(&managed_directory)))
        .into_iter()
        .map(|installation| fit_launcher_runtime::validate_runtime_installation(&installation))
        .collect()
}

fn configured_runtime_directory() -> PathBuf {
    fit_launcher_config::settings::commands::get_installation_settings()
        .runtime_directory
        .and_then(|path| {
            let path = path.trim().to_string();
            (!path.is_empty()).then_some(PathBuf::from(path))
        })
        .unwrap_or_else(fit_launcher_runtime::default_runtime_directory)
}

#[tauri::command(async)]
#[specta]
pub fn import_proton_runtime(
    source_path: String,
) -> Result<fit_launcher_runtime::RuntimeInstallation, String> {
    fit_launcher_runtime::import_runtime(source_path, configured_runtime_directory())
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub async fn list_proton_releases(
    repository: String,
) -> Result<Vec<fit_launcher_runtime::ProtonRelease>, String> {
    let directory = configured_runtime_directory();
    fit_launcher_runtime::list_proton_releases(&repository, Some(Path::new(&directory)))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
#[specta]
pub async fn download_proton_release(
    app: AppHandle,
    repository: String,
    release_tag: String,
    download_url: String,
    archive_name: String,
) -> Result<fit_launcher_runtime::RuntimeInstallation, String> {
    let key = proton_download_key(&repository, &release_tag);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut active = proton_downloads()
            .lock()
            .map_err(|_| "Proton download registry is unavailable".to_string())?;
        if active.contains_key(&key) {
            return Err(format!("{repository} {release_tag} is already downloading"));
        }
        active.insert(key.clone(), cancel_flag.clone());
    }

    let directory = configured_runtime_directory();
    let progress_app = app.clone();
    let cancel_for_download = cancel_flag.clone();
    let result = fit_launcher_runtime::download_proton_release_with_progress(
        directory,
        &repository,
        &release_tag,
        &download_url,
        &archive_name,
        move |progress| {
            let payload = ProtonDownloadProgressPayload {
                repository: progress.repository,
                version: progress.version,
                downloaded_bytes: progress.downloaded_bytes,
                total_bytes: progress.total_bytes,
                phase: progress.phase,
            };
            let _ = progress_app.emit("fit-launcher:proton-download-progress", payload);
        },
        move || cancel_for_download.load(Ordering::Relaxed),
    )
    .await;

    if let Ok(mut active) = proton_downloads().lock() {
        active.remove(&key);
    }

    result.map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn cancel_proton_release(repository: String, release_tag: String) -> Result<(), String> {
    let key = proton_download_key(&repository, &release_tag);
    let active = proton_downloads()
        .lock()
        .map_err(|_| "Proton download registry is unavailable".to_string())?;
    match active.get(&key) {
        Some(cancel_flag) => {
            cancel_flag.store(true, Ordering::Relaxed);
            Ok(())
        }
        None => Err(format!("No active download for {repository} {release_tag}")),
    }
}

#[tauri::command(async)]
#[specta]
pub fn remove_managed_runtime(root_path: String) -> Result<(), String> {
    let managed_root = fs::canonicalize(configured_runtime_directory())
        .map_err(|error| format!("Managed runtime directory is unavailable: {error}"))?;
    let target = fs::canonicalize(&root_path)
        .map_err(|error| format!("Runtime directory is unavailable: {error}"))?;
    if target == managed_root || !target.starts_with(&managed_root) {
        return Err("Only runtimes inside Fit Launcher's managed directory can be removed".into());
    }
    fs::remove_dir_all(target).map_err(|error| error.to_string())
}

#[tauri::command]
#[specta]
pub async fn download_latest_proton() -> Result<fit_launcher_runtime::RuntimeInstallation, String> {
    let directory = configured_runtime_directory();
    fit_launcher_runtime::download_latest_ge_proton(directory)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn stop_game_process(
    state: State<'_, fit_launcher_runtime::RuntimeManager>,
    pid: u32,
    force: bool,
) -> Result<bool, String> {
    state.stop(pid, force).map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn list_running_game_processes(
    state: State<'_, fit_launcher_runtime::RuntimeManager>,
) -> Result<Vec<fit_launcher_runtime::RunningProcess>, String> {
    state.list().map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn list_launch_sessions() -> Vec<fit_launcher_runtime::LaunchSession> {
    fit_launcher_runtime::list_launch_sessions()
}

#[tauri::command(async)]
#[specta]
pub fn clear_launch_sessions() -> Result<(), String> {
    fit_launcher_runtime::clear_launch_sessions().map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn export_launch_sessions(path: String) -> Result<(), String> {
    fit_launcher_runtime::export_launch_sessions(path).map_err(|error| error.to_string())
}

#[tauri::command]
#[specta]
pub fn get_default_prefix_path(game_id: String) -> Option<String> {
    fit_launcher_runtime::default_prefix_path(&game_id)
        .map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command(async)]
#[specta]
pub fn initialize_runtime_prefix(path: String) -> Result<String, String> {
    fit_launcher_runtime::initialize_prefix(path)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn discover_steam_installations() -> Vec<fit_launcher_steam::SteamInstallation> {
    fit_launcher_steam::discover_steam_installations()
}

#[tauri::command(async)]
#[specta]
pub fn discover_linux_tools() -> Vec<fit_launcher_runtime::LinuxToolInstallation> {
    fit_launcher_runtime::discover_linux_tools()
}

#[tauri::command(async)]
#[specta]
pub fn open_steam_add_nonsteam_dialog() -> Result<(), String> {
    fit_launcher_steam::open_add_nonsteam_game_dialog().map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn create_managed_steam_shortcut(game_id: String, title: String) -> Result<String, String> {
    let launcher = std::env::current_exe().map_err(|error| error.to_string())?;
    for installation in fit_launcher_steam::discover_steam_installations() {
        if fit_launcher_steam::steam_client_status(Path::new(&installation.root_path)).api_available
        {
            match fit_launcher_steam::add_shortcut_via_client(&title, &launcher, &game_id) {
                Ok(app_id) => return Ok(format!("steam-client:{app_id}")),
                Err(error) => {
                    tracing::warn!(%error, "SteamClient shortcut API failed; using desktop wrapper fallback")
                }
            }
        }
    }
    let wrapper = fit_launcher_steam::create_desktop_wrapper(&game_id, &title, &launcher)
        .map_err(|error| error.to_string())?;
    let _ = fit_launcher_steam::add_desktop_wrapper_to_steam(&wrapper);
    Ok(wrapper.to_string_lossy().into_owned())
}

#[tauri::command(async)]
#[specta]
pub fn get_steam_client_status() -> Vec<(String, fit_launcher_steam::SteamClientStatus)> {
    fit_launcher_steam::discover_steam_installations()
        .into_iter()
        .map(|installation| {
            let status =
                fit_launcher_steam::steam_client_status(Path::new(&installation.root_path));
            (installation.id, status)
        })
        .collect()
}

#[tauri::command(async)]
#[specta]
pub fn enable_steam_client_api() -> Result<(), String> {
    let installation = fit_launcher_steam::discover_steam_installations()
        .into_iter()
        .next()
        .ok_or_else(|| "Steam installation was not found".to_string())?;
    fit_launcher_steam::enable_client_api_on_next_start(Path::new(&installation.root_path))
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn reconcile_managed_steam_shortcuts(
    shortcuts: Vec<fit_launcher_steam::ShortcutSpec>,
) -> Result<Vec<fit_launcher_steam::ManagedShortcut>, String> {
    let launcher = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut fallback_shortcuts = Vec::new();
    for shortcut in shortcuts {
        let handled = fit_launcher_steam::discover_steam_installations()
            .into_iter()
            .filter(|installation| {
                fit_launcher_steam::steam_client_status(Path::new(&installation.root_path))
                    .api_available
            })
            .any(|_| {
                fit_launcher_steam::add_shortcut_via_client(
                    &shortcut.title,
                    &launcher,
                    &shortcut.game_id,
                )
                .is_ok()
            });
        if !handled {
            fallback_shortcuts.push(shortcut);
        }
    }
    fit_launcher_steam::reconcile_managed_shortcuts(&fallback_shortcuts, &launcher)
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn list_managed_steam_shortcuts() -> Vec<fit_launcher_steam::ManagedShortcut> {
    fit_launcher_steam::list_managed_shortcuts()
}

#[tauri::command(async)]
#[specta]
pub fn remove_managed_steam_shortcut(game_id: String) -> Result<bool, String> {
    for installation in fit_launcher_steam::discover_steam_installations() {
        if fit_launcher_steam::steam_client_status(Path::new(&installation.root_path)).api_available
            && let Some(app_id) = fit_launcher_steam::find_shortcut_via_client(&game_id)
                .map_err(|error| error.to_string())?
        {
            fit_launcher_steam::remove_shortcut_via_client(app_id)
                .map_err(|error| error.to_string())?;
            return Ok(true);
        }
    }
    fit_launcher_steam::remove_managed_shortcut(&game_id).map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn repair_managed_steam_shortcut(game_id: String, title: String) -> Result<String, String> {
    let launcher = std::env::current_exe().map_err(|error| error.to_string())?;
    fit_launcher_steam::create_desktop_wrapper(&game_id, &title, &launcher)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
#[specta]
pub fn get_install_queue_status() -> Result<fit_launcher_ui_automation::QueueStatus, CustomError> {
    #[cfg(windows)]
    {
        return fit_launcher_ui_automation::controller_manager::get_install_queue_status()
            .map_err(|e| CustomError { message: e });
    }
    #[cfg(not(windows))]
    {
        Err(CustomError {
            message: "Installation queue is not available on this platform".to_string(),
        })
    }
}

#[tauri::command(async)]
#[specta]
pub fn is_controller_running() -> bool {
    #[cfg(windows)]
    {
        fit_launcher_ui_automation::controller_manager::ControllerManager::global().is_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[tauri::command]
#[specta]
pub fn quit_app() {
    use std::sync::atomic::Ordering;

    info!("quit_app called - setting QUITTING flag and exiting...");
    crate::bootstrap::tray::QUITTING.store(true, Ordering::Release);
    std::process::exit(0);
}
