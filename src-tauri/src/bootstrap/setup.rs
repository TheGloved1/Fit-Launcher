use crate::bootstrap::hooks::shutdown_hook;
use crate::game_info::*;
use crate::image_colors::*;
use crate::utils::*;
use fit_launcher_cache::CacheManager;
use fit_launcher_download_manager::aria2::Aria2WsClient;
use fit_launcher_download_manager::manager::DownloadManager;
use fit_launcher_scraping::{
    discovery::refresh_discovery_games, errors::ScrapingError, rebuild_search_index,
    scraping::run_all_scrapers, sitemap::download_all_sitemaps,
};
use fit_launcher_torrent::{LibrqbitSession, functions::TorrentSession};
use fit_launcher_ui_automation::api::InstallationManager;
use lru::LruCache;
use std::{num::NonZeroUsize, sync::Arc, time::Instant};
use tauri::{Emitter, Manager, async_runtime::spawn};
use tokio::sync::Mutex;
use tracing::{error, info};

#[derive(Clone, Default, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum CatalogStartupPhase {
    #[default]
    Starting,
    SyncingSitemaps,
    UpdatingCatalog,
    BuildingIndex,
    Finished,
}

#[derive(Clone, Default, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStartupProgress {
    pub phase: CatalogStartupPhase,
    pub search_error: Option<String>,
}

#[derive(Default)]
pub struct CatalogStartupState(std::sync::Mutex<CatalogStartupProgress>);

#[tauri::command]
#[specta::specta]
pub fn catalog_startup_progress(
    startup: tauri::State<'_, CatalogStartupState>,
) -> CatalogStartupProgress {
    startup
        .0
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

fn report_catalog_progress(
    app: &tauri::AppHandle,
    phase: CatalogStartupPhase,
    search_error: Option<String>,
) {
    let progress = CatalogStartupProgress {
        phase,
        search_error,
    };
    let startup = app.state::<CatalogStartupState>();
    *startup.0.lock().unwrap_or_else(|error| error.into_inner()) = progress.clone();
    let _ = app.emit("catalog-startup-progress", progress);
}

fn search_startup_error(
    index_error: &ScrapingError,
    sync_errors: &[Option<&ScrapingError>],
) -> String {
    for error in sync_errors.iter().flatten() {
        let detail = match error {
            ScrapingError::TimeoutError(_) => "The catalog request timed out.".to_owned(),
            ScrapingError::HttpStatusCodeError(status) => {
                format!("The catalog site returned HTTP {status}.")
            }
            ScrapingError::ReqwestError(_) => {
                "Fit Launcher could not connect to the catalog site.".to_owned()
            }
            _ => continue,
        };
        return format!(
            "{detail} Check whether the site opens in your browser, then retry the catalog refresh."
        );
    }
    index_error.to_string()
}

/// Build and run the Tauri application.
///
/// This function intentionally stays synchronous.  GTK/WebKit owns the thread
/// that executes `app.run`; putting that event loop inside a `#[tokio::main]`
/// future makes Tokio consider GTK callbacks an async context.  That is unsafe
/// for code which creates or drops a Tokio runtime while WebKit is servicing a
/// URI-scheme request and can abort the process from `blocking/shutdown.rs`.
pub fn start_app() -> anyhow::Result<()> {
    info!("start_app: starting");

    #[cfg(debug_assertions)]
    if std::env::var_os("FIT_LAUNCHER_EXPORT_BINDINGS").is_some() {
        use specta_typescript::Typescript;
        use tauri_helper::specta_collect_commands;

        let specta_builder =
            tauri_specta::Builder::<tauri::Wry>::new().commands(specta_collect_commands!());

        let path = std::env::var("FIT_LAUNCHER_BINDINGS_PATH")
            .unwrap_or_else(|_| "../src/bindings.ts".to_string());
        specta_builder
            .export(
                Typescript::default().bigint(specta_typescript::BigIntExportBehavior::Number),
                path,
            )
            .expect("Failed to export TS bindings");

        info!("Exported TypeScript bindings without starting the application");
        return Ok(());
    }

    let image_cache = Arc::new(Mutex::new(LruCache::<String, Vec<String>>::new(
        NonZeroUsize::new(30).unwrap(),
    )));

    // CRITICAL: single-instance plugin MUST be the FIRST plugin registered.
    // Otherwise it may not work reliably on Windows.
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            info!(
                "Single instance: Another instance attempted with args={:?} cwd={:?}",
                args, cwd
            );

            // Focus logic must be tolerant to hidden or partially initialized windows.
            if let Some(main) = app.get_webview_window("main") {
                info!("Single instance: Focusing main window");
                let _ = main.show();
                let _ = main.unminimize();
                let _ = main.set_focus();
            } else if let Some(splash) = app.get_webview_window("splashscreen") {
                info!("Single instance: Focusing splashscreen");
                let _ = splash.show();
                let _ = splash.unminimize();
                let _ = splash.set_focus();
            } else {
                info!("Single instance: No windows found to focus");
            }
        }))
        // Register remaining plugins after single-instance
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_process::init());

    let app = builder
        .setup({
            let image_cache = image_cache;

            move |app| {
                let app_handle = app.handle().clone();

                // Initialize state here to ensure it only runs on the primary instance.
                app.manage(image_cache);
                app.manage(InstallationManager::new());
                app.manage(fit_launcher_runtime::RuntimeManager::default());
                app.manage(CatalogStartupState::default());

                // TorrentSession::new() is synchronous (just loads config from disk),
                // ensuring state is available immediately for commands like get_download_settings.
                // Wrapped in Arc so it can be shared with Aria2WsClient for reconnection.
                let torrent_session = Arc::new(TorrentSession::new());
                app.manage(torrent_session);

                shutdown_hook(app_handle.clone());

                for create_fn in [
                    fit_launcher_config::settings::creation::create_installation_settings_file,
                    fit_launcher_config::settings::creation::create_gamehub_settings_file,
                    fit_launcher_config::settings::creation::create_image_cache_file,
                ] {
                    if let Err(err) = create_fn() {
                        error!("Error creating settings: {:#?}", err);
                    }
                }

                // Network and download subsystems are started asynchronously so UI can render early.
                spawn({
                    let app = app_handle.clone();
                    async move {
                        info!("Download subsystem spawn: starting LibrqbitSession");
                        // LibrqbitSession creates a torrent session which may be heavier.
                        let librqbit = LibrqbitSession::new().await;
                        info!("Download subsystem spawn: LibrqbitSession created, managing state");
                        app.manage(librqbit);

                        info!("Download subsystem spawn: getting TorrentSession state");
                        let session = app.state::<Arc<TorrentSession>>();
                        let librqbit = app.state::<LibrqbitSession>();

                        info!("Download subsystem spawn: calling init_client");
                        match session.init_client().await {
                            Ok(_) => {
                                info!("Download subsystem spawn: init_client succeeded, getting aria2_client");
                                if let Ok(client) = session.aria2_client().await {
                                    let client = Arc::new(Mutex::new(client));
                                    // Clone the Arc<TorrentSession> for Aria2WsClient reconnection capability
                                    let session_arc = Arc::clone(&session);

                                    info!("Download subsystem spawn: creating DownloadManager");
                                    let manager = DownloadManager::new(
                                        Arc::new(Mutex::new(Aria2WsClient::new(client.clone(), session_arc))),
                                        app.clone(),
                                        session.config().await.rpc,
                                        librqbit.clone(),
                                    );

                                    // Register the manager before loading persisted jobs. The
                                    // frontend can start issuing commands as soon as the window
                                    // is visible; delaying manage() made those commands fail with
                                    // "state not managed" during startup.
                                    app.manage(manager.clone());

                                    if let Err(e) = manager.load_from_disk().await {
                                        error!("Failed to load persisted jobs: {:?}", e);
                                    }

                                    info!("Download subsystem spawn: managing DownloadManager and starting dispatcher");
                                    fit_launcher_download_manager::dispatch::spawn_dispatcher(
                                        manager, client,
                                    );
                                    info!("Download subsystem spawn: complete");
                                }
                            }
                            Err(err) => error!("ARIA2 init failed: {:#?}", err),
                        }
                    }
                });

                // Heavy startup work is isolated on a dedicated runtime to avoid blocking Tauri.
                let app_for_scrapers = app_handle.clone();
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("Failed to create runtime");

                    let local = tokio::task::LocalSet::new();

                    local.block_on(&rt, async move {
                        let start = Instant::now();

                        report_catalog_progress(
                            &app_for_scrapers,
                            CatalogStartupPhase::SyncingSitemaps,
                            None,
                        );
                        info!("Phase 1: Syncing sitemap data...");
                        let sitemap_error = download_all_sitemaps(&app_for_scrapers).await.err();
                        if let Some(error) = &sitemap_error {
                            error!("Sitemap sync failed: {error:#?}");
                        }

                        report_catalog_progress(
                            &app_for_scrapers,
                            CatalogStartupPhase::UpdatingCatalog,
                            None,
                        );
                        info!("Phase 2: Updating game categories...");
                        let category_error = run_all_scrapers(app_for_scrapers.clone()).await.err();
                        if let Some(error) = &category_error {
                            error!("Scrapers failed: {error:#?}");
                        }

                        report_catalog_progress(
                            &app_for_scrapers,
                            CatalogStartupPhase::BuildingIndex,
                            None,
                        );
                        info!("Phase 3: Building search index...");
                        let search_error = rebuild_search_index(app_for_scrapers.clone())
                            .await
                            .err()
                            .map(|error| {
                                error!("Search index build failed: {error:#?}");
                                search_startup_error(
                                    &error,
                                    &[sitemap_error.as_ref(), category_error.as_ref()],
                                )
                            });
                        report_catalog_progress(
                            &app_for_scrapers,
                            CatalogStartupPhase::Finished,
                            search_error.clone(),
                        );
                        if let Some(main) = app_for_scrapers.get_window("main") {
                            if let Some(error) = search_error {
                                let _ = main.emit("search-index-error", error);
                            } else {
                                let _ = main.emit("search-index-ready", ());
                            }
                            let _ = main.emit("backend-ready", ());
                        }

                        info!("Startup complete in {:?}", start.elapsed());
                    });

                    // Make the runtime lifetime explicit. `block_on` has returned
                    // before this point, so the runtime is dropped on this worker
                    // thread, never from a GTK/WebKit callback or the Tauri event
                    // loop thread.
                    drop(local);
                    drop(rt);
                });

                spawn({
                    let app = app_handle.clone();
                    async move {
                        if let Err(err) = refresh_discovery_games(app).await {
                            error!("refresh_discovery_games failed: {:#?}", err);
                        }
                    }
                });

                spawn({
                    let app = app_handle.clone();
                    async move {
                        crate::bootstrap::network::perform_network_request(app).await;
                    }
                });

                spawn({
                    let app = app_handle.clone();
                    async move {
                        match CacheManager::new().await {
                            Ok(manager) => {
                                app.manage(Arc::new(manager));
                            }
                            Err(e) => {
                                error!("Failed to create cache manager: {e}");
                            }
                        }
                    }
                });

                if let Err(e) = crate::bootstrap::tray::setup_tray(app) {
                    error!("Tray setup failed: {:#?}", e);
                }



                // Catalog/network refreshes are background work, not an app
                // readiness gate. Let Solid mount and remain interactive while
                // the dedicated worker advances the startup phases.
                if let Some(splash) = app.get_webview_window("splashscreen") {
                    let _ = splash.close();
                }
                if let Some(main) = app.get_webview_window("main") {
                    let _ = main.show();
                }

                Ok(())
            }
        })
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri_helper::tauri_collect_commands!());

    let app = app.build(tauri::generate_context!())?;

    app.run(|app_handle, event| {
        match event {
            tauri::RunEvent::ExitRequested { api, .. } => {
                // Tray-based UX requires suppressing implicit exits unless explicitly quitting.
                if crate::bootstrap::tray::QUITTING.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }

                if let Some(main) = app_handle.get_webview_window("main") {
                    let _ = main.hide();
                }
                api.prevent_exit();
            }
            tauri::RunEvent::Exit => {
                // Shutdown subsystems before process exit. The GTK event-loop
                // callback is synchronous and is not a Tokio context, so use
                // Tauri's runtime bridge instead of calling tokio::spawn
                // directly here. This prevents orphaned aria2c processes and
                // avoids the "no reactor running" panic during shutdown.
                info!("RunEvent::Exit - shutting down subsystems");

                if let Some(librqbit) = app_handle.try_state::<LibrqbitSession>() {
                    librqbit.shutdown();
                }

                if let Some(session) = app_handle.try_state::<Arc<TorrentSession>>() {
                    let session = Arc::clone(session.inner());
                    tauri::async_runtime::block_on(async move {
                        session.shutdown().await;
                    });
                }

                info!("Subsystems shut down, process exiting");
            }
            _ => {}
        }
    });

    Ok(())
}
