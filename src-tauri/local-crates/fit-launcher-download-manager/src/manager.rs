use crate::aria2::Aria2WsClient;
use crate::debouncer::SaveDebouncer;
use crate::error::DownloadManagerError;
use crate::persistence::{load_jobs, save_jobs_atomic};
use crate::types::*;
use anyhow::{Context, Result};
use aria2_ws::response::{File as AriaFile, Status};
use chrono::Utc;
use fit_launcher_ddl::DirectLink;
use fit_launcher_scraping::structs::Game;
use fit_launcher_torrent::model::FileInfo;
use fit_launcher_torrent::{FitLauncherConfigAria2, LibrqbitSession};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{Emitter, State};
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, error, info};
#[cfg(windows)]
use uuid::Uuid;

/// Debounce time for saving to disk
const SAVE_DEBOUNCE_MS: u64 = 400;

/// Minimum time between emissions for the same job (in milliseconds)
const EMIT_THROTTLE_MS: u64 = 250;

fn recompute_aggregated_status(status: &mut AggregatedStatus) {
    status.total_length = status.per_file.values().map(|item| item.total_length).sum();
    status.completed_length = status
        .per_file
        .values()
        .map(|item| item.completed_length)
        .sum();
    status.download_speed = status
        .per_file
        .values()
        .map(|item| item.download_speed)
        .sum();
    status.upload_speed = status.per_file.values().map(|item| item.upload_speed).sum();
    status.progress_percentage = if status.total_length > 0 {
        (status.completed_length as f64 / status.total_length as f64) * 100.0
    } else {
        0.0
    };

    let has_files = !status.per_file.is_empty();
    let all_complete = has_files
        && status
            .per_file
            .values()
            .all(|item| item.status == DownloadState::Complete);
    let any_active = status
        .per_file
        .values()
        .any(|item| item.status == DownloadState::Active);
    let any_paused = status
        .per_file
        .values()
        .any(|item| item.status == DownloadState::Paused || item.status == DownloadState::Waiting);
    let any_error = status
        .per_file
        .values()
        .any(|item| item.status == DownloadState::Error);

    status.state = if all_complete {
        DownloadState::Complete
    } else if any_active {
        DownloadState::Active
    } else if any_paused {
        DownloadState::Paused
    } else if any_error {
        DownloadState::Error
    } else {
        DownloadState::Waiting
    };
}

fn pause_status(status: &mut AggregatedStatus) {
    for file_status in status.per_file.values_mut() {
        if file_status.status != DownloadState::Complete {
            file_status.status = DownloadState::Paused;
        }
        file_status.download_speed = 0;
        file_status.upload_speed = 0;
    }
    recompute_aggregated_status(status);
}

fn is_safe_child(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut has_normal_component = false;
    for component in relative.components() {
        match component {
            Component::Normal(_) => has_normal_component = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal_component
}

fn common_download_root(target: &Path, files: &[AriaFile]) -> Option<PathBuf> {
    let mut parents = files
        .iter()
        .filter(|file| file.selected)
        .filter_map(|file| Path::new(&file.path).parent())
        .filter(|parent| is_safe_child(target, parent));
    let mut common = parents.next()?.to_path_buf();

    for parent in parents {
        while !parent.starts_with(&common) {
            if !common.pop() || common == target {
                return None;
            }
        }
    }

    is_safe_child(target, &common).then_some(common)
}

fn update_torrent_job_path(job: &mut Job, files: &[AriaFile]) {
    if job.source != DownloadSource::Torrent {
        return;
    }
    if let Some(root) = common_download_root(&job.metadata.target_path, files) {
        job.job_path = root;
    }
}

fn normalize_loaded_job(job: &mut Job) {
    if job.state == DownloadState::Complete {
        if let Some(status) = job.status.as_mut() {
            status.state = DownloadState::Complete;
            status.download_speed = 0;
            status.upload_speed = 0;
            for file_status in status.per_file.values_mut() {
                file_status.download_speed = 0;
                file_status.upload_speed = 0;
            }
        }
        return;
    }

    let known_gids: HashSet<&str> = job.gids.iter().map(String::as_str).collect();
    let mut torrent_files = Vec::new();

    if let Some(status) = job.status.as_mut() {
        status
            .per_file
            .retain(|gid, _| known_gids.contains(gid.as_str()));
        for file_status in status.per_file.values() {
            torrent_files.extend(file_status.files.iter().cloned());
        }
        pause_status(status);
        job.state = status.state.clone();
    } else {
        job.state = DownloadState::Paused;
    }

    update_torrent_job_path(job, &torrent_files);
}

fn should_respawn_after_reconnect(state: &DownloadState, surviving_tasks: usize) -> bool {
    surviving_tasks == 0
        && matches!(
            state,
            DownloadState::Active | DownloadState::Waiting | DownloadState::Error
        )
}

async fn remove_downloaded_files(job: &Job) -> Result<()> {
    let target = &job.metadata.target_path;
    let mut root = None;
    let mut files = Vec::new();

    if is_safe_child(target, &job.job_path) && tokio::fs::metadata(&job.job_path).await.is_ok() {
        root = Some(job.job_path.clone());
    } else if let Some(status) = &job.status {
        files = status
            .per_file
            .values()
            .flat_map(|file_status| file_status.files.iter().cloned())
            .collect();
        root = common_download_root(target, &files);
    }

    if let Some(path) = root {
        match tokio::fs::metadata(&path).await {
            Ok(metadata) if metadata.is_dir() => {
                tokio::fs::remove_dir_all(&path)
                    .await
                    .with_context(|| format!("remove download directory {}", path.display()))?;
            }
            Ok(_) => {
                tokio::fs::remove_file(&path)
                    .await
                    .with_context(|| format!("remove download file {}", path.display()))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    } else {
        // Single-file torrents and selections whose files live directly in the
        // target folder have no safe common child directory. Remove only their
        // explicitly reported files and never the configured target itself.
        let mut seen = HashSet::new();
        for file in files {
            let path = PathBuf::from(file.path);
            if !file.selected || !is_safe_child(target, &path) || !seen.insert(path.clone()) {
                continue;
            }
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("remove download file {}", path.display()));
                }
            }
        }
    }

    Ok(())
}

/// Download Manager
///
/// Note: Index were wrote to keep things fast for lookups and reconciling
///
/// If any contributor intends on adding something, please, make sure that you add an Index if needed.
pub struct DownloadManager {
    pub aria: Arc<tokio::sync::Mutex<Aria2WsClient>>,

    /// Lock order: read job data under jobs lock then immediatly release lock before RPC
    jobs: Arc<RwLock<HashMap<JobId, Job>>>,
    save: Arc<SaveDebouncer>,

    /// Serializes queue mutations with startup/reconnect recovery. Fine-grained
    /// locks are still released before aria2 and filesystem I/O; this lock only
    /// prevents two lifecycle operations from making conflicting decisions.
    lifecycle: Mutex<()>,

    /// gid -> JobId index
    gid_index: RwLock<HashMap<Gid, JobId>>,
    /// infohash -> JobId index
    infohash_index: RwLock<HashMap<String, JobId>>,
    /// Track last emission time per job to throttle events
    last_emit: RwLock<HashMap<JobId, Instant>>,
    persist_path: PathBuf,
    tauri_handle: tauri::AppHandle,
    pub aria_cfg: FitLauncherConfigAria2,
    /// Librqbit session owned here to regenerate metadata when needed
    torrent_session: Arc<LibrqbitSession>,
}

//todo: make it DRY

impl DownloadManager {
    pub fn new(
        aria: Arc<tokio::sync::Mutex<Aria2WsClient>>,
        handle: tauri::AppHandle,
        aria_cfg: FitLauncherConfigAria2,
        librqbit_state: State<'_, LibrqbitSession>,
    ) -> Arc<Self> {
        let persist_path = directories::BaseDirs::new()
            .expect("Could not determine base directories")
            .config_dir()
            .join("fitlauncher")
            .join("manager.json");

        let jobs = Arc::new(RwLock::new(HashMap::new()));

        let save = SaveDebouncer::new(
            jobs.clone(),
            persist_path.clone(),
            Duration::from_millis(SAVE_DEBOUNCE_MS),
        );
        let librqbit_sess = Arc::new(librqbit_state.clone().inner().to_owned());
        Arc::new(Self {
            aria,
            jobs,
            save,
            lifecycle: Mutex::new(()),
            gid_index: RwLock::new(HashMap::new()),
            infohash_index: RwLock::new(HashMap::new()),
            last_emit: RwLock::new(HashMap::new()),
            persist_path,
            tauri_handle: handle,
            aria_cfg,
            torrent_session: librqbit_sess,
        })
    }

    pub async fn request_save_debounced(&self) {
        self.save.request_save().await;
    }

    /// Emit job_updated event only if enough time has passed since last emission
    /// Always emits for state changes (Active/Paused/Complete), throttles progress updates
    async fn emit_job_updated_throttled(&self, job: &Job, force: bool) {
        let job_id = job.id.clone();
        let should_emit = if force {
            true
        } else {
            let mut last_emit = self.last_emit.write().await;
            let now = Instant::now();
            let should = last_emit
                .get(&job_id)
                .map(|last| now.duration_since(*last).as_millis() >= EMIT_THROTTLE_MS as u128)
                .unwrap_or(true);

            if should {
                last_emit.insert(job_id.clone(), now);
            }
            should
        };

        if should_emit {
            let _ = self.tauri_handle.emit("download::job_updated", job.clone());
        }
    }

    fn job_gids(job: &Job) -> HashSet<Gid> {
        let mut gids: HashSet<Gid> = job.gids.iter().cloned().collect();
        if let Some(status) = &job.status {
            gids.extend(status.per_file.keys().cloned());
        }
        gids
    }

    /// Reconcile persisted ownership with aria2 after startup or reconnect.
    /// This entry point participates in the same lifecycle serialization as
    /// user-driven pause/resume/remove operations.
    pub async fn reconcile_after_reconnect(self: &Arc<Self>) -> Result<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.reconcile_after_reconnect_locked().await
    }

    async fn reconcile_after_reconnect_locked(self: &Arc<Self>) -> Result<()> {
        let statuses = {
            let aria = self.aria.lock().await;
            aria.list_all()
                .await
                .map_err(|error| anyhow::anyhow!("list aria2 tasks: {error}"))?
        };
        let live_gids: HashSet<Gid> = statuses.iter().map(|status| status.gid.clone()).collect();

        let jobs_snapshot = self.all_jobs().await;
        let known_gids: HashSet<Gid> = jobs_snapshot.iter().flat_map(Self::job_gids).collect();

        let orphaned: Vec<Gid> = statuses
            .iter()
            .filter_map(|status| (!known_gids.contains(&status.gid)).then_some(status.gid.clone()))
            .collect();
        if !orphaned.is_empty() {
            info!(
                "Removing {} aria2 task(s) not owned by a download job",
                orphaned.len()
            );
        }
        for gid in orphaned {
            let aria = self.aria.lock().await;
            if let Err(error) = aria.remove(&gid).await {
                debug!("Could not remove orphaned aria2 task {gid}: {error:?}");
            }
        }

        let mut respawn = Vec::new();
        for job in jobs_snapshot {
            let dead: Vec<Gid> = Self::job_gids(&job)
                .into_iter()
                .filter(|gid| !live_gids.contains(gid))
                .collect();
            let surviving = job
                .gids
                .iter()
                .filter(|gid| live_gids.contains(*gid))
                .count();

            if !dead.is_empty() {
                self.prune_dead_gids(&job.id, &dead).await;
            }

            if should_respawn_after_reconnect(&job.state, surviving) {
                respawn.push(job.id);
            }
        }

        // Never call the public resume method while holding lifecycle; it
        // would recursively acquire this mutex. Paused and completed jobs are
        // intentionally absent from `respawn`.
        for job_id in respawn {
            info!("Respawning orphaned download job {job_id}");
            if let Err(error) = self.resume_locked(&job_id).await {
                error!("Could not respawn download job {job_id}: {error:?}");
            }
        }

        Ok(())
    }

    /// Remove stale task IDs from every manager index while retaining the
    /// logical job and its last useful progress snapshot.
    async fn prune_dead_gids(&self, job_id: &str, dead: &[Gid]) {
        if dead.is_empty() {
            return;
        }
        let dead: HashSet<&str> = dead.iter().map(String::as_str).collect();

        let snapshot = {
            let mut jobs = self.jobs.write().await;
            let Some(job) = jobs.get_mut(job_id) else {
                return;
            };
            job.gids.retain(|gid| !dead.contains(gid.as_str()));
            if let Some(status) = job.status.as_mut() {
                status
                    .per_file
                    .retain(|gid, _| !dead.contains(gid.as_str()));
                status.total_length = status.per_file.values().map(|item| item.total_length).sum();
                status.completed_length = status
                    .per_file
                    .values()
                    .map(|item| item.completed_length)
                    .sum();
                status.download_speed = 0;
                status.upload_speed = 0;
                status.progress_percentage = if status.total_length > 0 {
                    status.completed_length as f64 / status.total_length as f64 * 100.0
                } else {
                    0.0
                };
                status.state = job.state.clone();
            }
            job.metadata.updated_at = Utc::now();
            Some(job.clone())
        };

        {
            let mut gid_index = self.gid_index.write().await;
            for gid in dead {
                gid_index.remove(gid);
            }
        }

        if let Some(job) = snapshot {
            self.emit_job_updated_throttled(&job, true).await;
            self.request_save_debounced().await;
        }
    }

    async fn remove_job_tasks(&self, job: &Job) {
        for gid in Self::job_gids(job) {
            let aria = self.aria.lock().await;
            if let Err(error) = aria.remove(&gid).await {
                debug!("Could not remove aria2 task {}: {:?}", gid, error);
            }
        }
    }

    /// Insert a job and remove any previous record with the same deterministic
    /// ID. The old record's GIDs are removed from both indexes before the new
    /// record becomes observable, so late aria2 events cannot update the new
    /// job with stale progress.
    async fn insert_job(&self, job: Job) -> Option<Job> {
        let mut jobs = self.jobs.write().await;
        let mut gid_idx = self.gid_index.write().await;
        let mut hash_idx = self.infohash_index.write().await;

        let old_job = jobs.insert(job.id.clone(), job.clone());
        if let Some(old) = &old_job {
            for gid in Self::job_gids(old) {
                gid_idx.remove(&gid);
            }
            if let Some(torrent) = &old.torrent {
                hash_idx.remove(&torrent.info_hash);
            }
        }

        for gid in &job.gids {
            gid_idx.insert(gid.clone(), job.id.clone());
        }
        if let Some(torrent) = &job.torrent {
            hash_idx.insert(torrent.info_hash.clone(), job.id.clone());
        }

        old_job
    }

    /// Load persisted jobs and rebuild indexes.
    ///
    /// Lock order for manager state is always jobs -> gid_index ->
    /// infohash_index. aria2 RPC is performed after those guards are released.
    pub async fn load_from_disk(self: &Arc<Self>) -> Result<()> {
        let _lifecycle = self.lifecycle.lock().await;
        let map = load_jobs(&self.persist_path).await.context("load jobs")?;

        {
            let mut jobs_lock = self.jobs.write().await;
            let mut idx_lock = self.gid_index.write().await;
            let mut idx_hash = self.infohash_index.write().await;

            jobs_lock.clear();
            idx_lock.clear();
            idx_hash.clear();

            for (id, mut job) in map.into_iter() {
                // Persisted status is useful for immediate progress/file UI,
                // but old respawn GIDs must not remain in the aggregate.
                normalize_loaded_job(&mut job);
                job.metadata.updated_at = Utc::now();

                for g in job.gids.iter() {
                    idx_lock.insert(g.clone(), id.clone());
                }
                if let Some(t) = &job.torrent {
                    idx_hash.insert(t.info_hash.clone(), id.clone());
                }

                jobs_lock.insert(id.clone(), job);
            }
        }

        info!("Loaded {} jobs from disk", self.jobs.read().await.len());

        if let Err(error) = self.reconcile_after_reconnect_locked().await {
            // Reconciliation is defensive cleanup and must not prevent the
            // application from opening if aria2 is temporarily unavailable.
            error!("Could not reconcile restored downloads: {error:?}");
        }

        // Pause restored live tasks synchronously. A detached pause task races
        // with user resume and reconnect recovery, which can make a paused job
        // active again immediately after startup.
        let jobs_snapshot = self.all_jobs().await;
        for job in &jobs_snapshot {
            if job.state != DownloadState::Paused {
                continue;
            }

            let mut dead = Vec::new();
            for gid in &job.gids {
                let result = self.aria.lock().await.pause(gid).await;
                if let Err(error) = result {
                    debug!("Could not pause restored gid {gid}: {error}");
                    if error.to_string().contains("not found") {
                        dead.push(gid.clone());
                    }
                }
            }
            if !dead.is_empty() {
                self.prune_dead_gids(&job.id, &dead).await;
            }
        }

        self.save_now().await?;
        let restored_jobs = self.all_jobs().await;
        for job in &restored_jobs {
            let _ = self.tauri_handle.emit("download::job_updated", job.clone());
        }
        let _ = self
            .tauri_handle
            .emit("download::manager_ready", restored_jobs.len());

        Ok(())
    }

    /// Immediate save (no debounce) safe to call from anywhere.
    pub async fn save_now(&self) -> Result<()> {
        let snapshot: HashMap<_, _> = self.jobs.read().await.clone();
        save_jobs_atomic(self.persist_path.clone(), &snapshot)
            .await
            .context("save jobs")?;
        Ok(())
    }

    pub async fn add_ddl_job(
        self: &Arc<Self>,
        files: Vec<DirectLink>,
        target: PathBuf,
        game: Game,
        installer_runtime: Option<InstallerRuntimeOverride>,
    ) -> Result<JobId> {
        if files.is_empty() {
            return Err(DownloadManagerError::DdlInitError(
                "No direct download files were selected".into(),
            )
            .into());
        }

        // Use UUID as folder name to avoid unicode/ASCII issues with installer controller
        // The installer controller has issues with certain unicode characters, but setup.exe
        // doesn't care about its parent folder name - only the final install path matters
        //todo: fix here use same uuid logic
        let job_id = generate_deterministic_job_id(&game, &target);
        let folder_name = job_id.to_string();
        let dir = target.join(folder_name);

        let files = files
            .into_iter()
            .map(|mut file| {
                if file.filename.trim().is_empty() {
                    file.filename = file
                        .url
                        .split('?')
                        .next()
                        .and_then(|url| url.rsplit('/').next())
                        .filter(|name| !name.is_empty())
                        .unwrap_or("download.bin")
                        .to_string();
                }
                file
            })
            .collect::<Vec<_>>();

        for file in &files {
            if !file.url.starts_with("http://") && !file.url.starts_with("https://") {
                return Err(DownloadManagerError::DdlInitError(format!(
                    "Unsupported direct-download URL: {}",
                    file.url
                ))
                .into());
            }
        }

        let mut job = Job::new_ddl(
            files.clone(),
            target.clone(),
            game,
            dir.clone(),
            installer_runtime,
        );

        // prepare add_uri calls with cfg (do RPC calls outside of job locks plz)
        let cfg = self.aria_cfg.clone();

        tokio::fs::create_dir_all(&dir)
            .await
            .with_context(|| format!("create direct-download directory {}", dir.display()))?;

        let _lifecycle = self.lifecycle.lock().await;

        let dir_str = Some(dir.to_string_lossy().to_string());

        let mut gids: Vec<String> = Vec::with_capacity(files.len());
        for f in files.iter() {
            let filename = f.filename.clone();
            let url = f.url.clone();
            let aria_guard = self.aria.lock().await;
            match aria_guard
                .add_uri(vec![url], dir_str.clone(), Some(filename), cfg.clone())
                .await
            {
                Ok(gid) => gids.push(gid),
                Err(error) => {
                    // Direct downloads create one aria2 task per file. If a
                    // later file fails, clean up tasks already created for
                    // this game instead of leaving phantom active transfers.
                    drop(aria_guard);
                    for gid in &gids {
                        let aria = self.aria.lock().await;
                        if let Err(cleanup_error) = aria.remove(gid).await {
                            debug!(
                                "Could not clean up failed DDL task {}: {:?}",
                                gid, cleanup_error
                            );
                        }
                    }
                    return Err(error.into());
                }
            }
        }
        info!("All direct links have successfully start !");

        // register job & indices
        job.id = job_id.to_string();
        job.gids = gids.clone();
        job.state = DownloadState::Active;
        job.metadata.updated_at = Utc::now();

        if let Some(old_job) = self.insert_job(job.clone()).await {
            info!("Replacing existing download job {}", old_job.id);
            self.remove_job_tasks(&old_job).await;
        }

        self.emit_job_updated_throttled(&job, true).await;

        self.request_save_debounced().await;
        Ok(job.id)
    }

    pub async fn add_torrent_job(
        self: &Arc<Self>,
        magnet: String,
        files_list: Vec<usize>,
        target: PathBuf,
        game: Game,
        installer_runtime: Option<InstallerRuntimeOverride>,
    ) -> Result<JobId> {
        let meta = self
            .torrent_session
            .get_metadata_only(magnet.clone())
            .await
            .context("librqbit: get metadata")?;

        let bytes = meta.torrent_bytes.to_vec();

        let info_hash = meta.info_hash.clone().as_string();
        let mut files = Vec::new();
        if let Some(multi) = &meta.info.files {
            for (i, file) in multi.iter().enumerate() {
                let file_path = file
                    .path
                    .iter()
                    .map(|part| std::str::from_utf8(part).unwrap_or("<invalid utf8>"))
                    .collect::<std::path::PathBuf>();

                files.push(FileInfo {
                    file_name: file_path,
                    length: file.length,
                    file_index: i,
                });
            }
        } else if let Some(length) = meta.info.length {
            let file_name = meta
                .info
                .name
                .as_ref()
                .map(|name_bytes| std::str::from_utf8(name_bytes).unwrap_or("unnamed"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("unnamed"));

            files.push(FileInfo {
                file_name,
                length,
                file_index: 0,
            });
        }

        let selected_files: Vec<FileInfo> = files_list
            .iter()
            .filter_map(|&i| files.get(i).cloned())
            .collect();

        let job_id = generate_deterministic_job_id(&game, &target);
        // aria2 stores multi-file torrents under the torrent's root name, not
        // the manager UUID. Keep the real path so installation and deletion
        // operate on the files aria2 actually wrote.
        let job_path = meta
            .info
            .name
            .as_ref()
            .and_then(|name| std::str::from_utf8(name).ok())
            .map(|name| target.join(name))
            .filter(|path| is_safe_child(&target, path))
            .unwrap_or_else(|| target.join(job_id.to_string()));

        let mut job = Job::new_torrent(
            bytes.clone(),
            files_list.clone(),
            info_hash.clone(),
            magnet.clone(),
            target.clone(),
            job_path,
            selected_files,
            game,
            installer_runtime,
        );

        let dir = Some(target.to_string_lossy().to_string());

        let _lifecycle = self.lifecycle.lock().await;
        let _cfg = self.aria_cfg.clone();
        let aria_guard = self.aria.lock().await;

        let gid = aria_guard
            .add_torrent(bytes.clone(), dir.clone(), files_list.clone())
            .await?;
        drop(aria_guard);

        job.id = job_id.to_string();
        job.gids = vec![gid.clone()];
        job.state = DownloadState::Active;
        job.metadata.updated_at = Utc::now();

        if let Some(old_job) = self.insert_job(job.clone()).await {
            info!("Replacing existing download job {}", old_job.id);
            self.remove_job_tasks(&old_job).await;
        }

        self.emit_job_updated_throttled(&job, true).await;
        self.request_save_debounced().await;
        Ok(job.id)
    }

    pub async fn pause(&self, job_id: &str) -> Result<()> {
        let _lifecycle = self.lifecycle.lock().await;
        // clone gids while holding the job lock, then do RPC outside
        let (gids, job_snapshot): (Option<Vec<Gid>>, Option<Job>) = {
            let mut jobs = self.jobs.write().await;
            if let Some(job) = jobs.get_mut(job_id) {
                if job.state == DownloadState::Complete {
                    return Ok(());
                }
                let g = job.gids.clone();
                job.state = DownloadState::Paused;
                if let Some(status) = job.status.as_mut() {
                    pause_status(status);
                    job.state = status.state.clone();
                }
                job.metadata.updated_at = Utc::now();
                let snap = job.clone();

                (Some(g), Some(snap))
            } else {
                (None, None)
            }
        };

        if let Some(gids) = gids {
            let mut dead = Vec::new();
            for gid in gids {
                let aria_guard = self.aria.lock().await;
                if let Err(e) = aria_guard.pause(&gid).await {
                    if e.to_string().contains("not found") {
                        dead.push(gid);
                    } else {
                        error!("aria pause failed for gid {}: {:?}", gid, e);
                    }
                }
            }
            if !dead.is_empty() {
                self.prune_dead_gids(job_id, &dead).await;
            }
        }

        if let Some(job) = job_snapshot {
            // Pause is acknowledged only after the state and the pruned GID
            // set are durably persisted. This prevents a successful pause
            // response from being lost during an immediate restart.
            self.save_now().await?;
            let committed = self.jobs.read().await.get(job_id).cloned().unwrap_or(job);
            self.emit_job_updated_throttled(&committed, true).await;
        }

        Ok(())
    }

    #[allow(unused)]
    pub async fn resume(self: &Arc<Self>, job_id: &str) -> Result<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.resume_locked(job_id).await
    }

    async fn resume_locked(self: &Arc<Self>, job_id: &str) -> Result<()> {
        // We'll follow lock order AGAIN: read job metadata under jobs lock then release lock before RPC.
        // Acquire a clone of the job to operate on, but keep a marker that we will update the real job later. This was decided to avoid any heavy locking.
        let job_opt = {
            let jobs = self.jobs.read().await;
            jobs.get(job_id).cloned()
        };

        let job = match job_opt {
            Some(j) => j,
            None => return Ok(()),
        };

        if job.state == DownloadState::Complete {
            return Ok(());
        }

        let mut resumed_count = 0usize;
        let mut resumed_statuses = Vec::new();

        for gid in job.gids.clone() {
            let aria_guard = self.aria.lock().await;
            match aria_guard.resume(&gid).await {
                Ok(_) => {
                    resumed_count += 1;
                    if let Ok(status) = aria_guard.status(&gid).await {
                        resumed_statuses.push(status);
                    }
                }
                Err(e) => {
                    error!("Failed to resume gid {}: {:?}", gid, e);
                }
            }
        }

        if !job.gids.is_empty() && resumed_count == job.gids.len() {
            let job_snapshot = {
                let mut jobs_lock = self.jobs.write().await;
                if let Some(j) = jobs_lock.get_mut(job_id) {
                    j.state = DownloadState::Active;
                    j.metadata.updated_at = Utc::now();
                    Some(j.clone())
                } else {
                    None
                }
            };

            self.save_now().await?;
            if let Some(job) = job_snapshot {
                self.emit_job_updated_throttled(&job, true).await;
            }
            if !resumed_statuses.is_empty() {
                self.on_aria2_update(resumed_statuses).await;
            }
            return Ok(());
        }

        // A partially resumed multi-file DDL job is not healthy. Remove every
        // stale/partial task and respawn one coherent set with continue=true.
        let mut stale_gids: HashSet<Gid> = job.gids.iter().cloned().collect();
        if let Some(status) = &job.status {
            stale_gids.extend(status.per_file.keys().cloned());
        }
        for gid in stale_gids {
            let aria_guard = self.aria.lock().await;
            if let Err(error) = aria_guard.remove(&gid).await {
                debug!("Could not forget stale gid {}: {:?}", gid, error);
            }
        }

        // A prior application instance can leave a torrent registered under a
        // GID no longer present in manager.json. Forget every matching result
        // before adding the torrent again.
        if let Some(torrent) = &job.torrent {
            let matching_gids = {
                let aria_guard = self.aria.lock().await;
                aria_guard
                    .list_all()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|status| {
                        status.info_hash.as_deref() == Some(torrent.info_hash.as_str())
                    })
                    .map(|status| status.gid)
                    .collect::<Vec<_>>()
            };
            for gid in matching_gids {
                let aria_guard = self.aria.lock().await;
                if let Err(error) = aria_guard.remove(&gid).await {
                    debug!(
                        "Could not forget duplicate torrent gid {}: {:?}",
                        gid, error
                    );
                }
            }
        }

        match job.source {
            DownloadSource::Ddl => self.resume_ddl(&job).await?,
            DownloadSource::Torrent => self.resume_torrent(&job).await?,
        }

        Ok(())
    }

    async fn resume_ddl(&self, job: &Job) -> Result<()> {
        if let Some(ddl) = &job.ddl {
            println!("Resume: {:#?}", job);
            let cfg = self.aria_cfg.clone();
            let dir = Some(
                job.metadata
                    .target_path
                    .join(&job.id)
                    .to_string_lossy()
                    .to_string(),
            );
            let mut new_gids = Vec::with_capacity(ddl.files.len());
            let mut new_statuses = Vec::with_capacity(ddl.files.len());

            for f in ddl.files.iter() {
                let aria_guard = self.aria.lock().await;
                match aria_guard
                    .add_uri(
                        vec![f.url.clone()],
                        dir.clone(),
                        Some(f.filename.clone()),
                        cfg.clone(),
                    )
                    .await
                {
                    Ok(gid) => {
                        if let Ok(status) = aria_guard.status(&gid).await {
                            new_statuses.push(status);
                        }
                        new_gids.push(gid);
                    }
                    Err(e) => error!("Failed to respawn DDL gid for {}: {:?}", job.id, e),
                }
            }

            if new_gids.len() != ddl.files.len() {
                for gid in &new_gids {
                    let aria_guard = self.aria.lock().await;
                    let _ = aria_guard.remove(gid).await;
                }
                return Err(anyhow::anyhow!(
                    "Only {} of {} direct-download files could be restarted",
                    new_gids.len(),
                    ddl.files.len()
                ));
            }

            if !new_gids.is_empty() {
                let job_snapshot = {
                    let mut jobs = self.jobs.write().await;
                    if let Some(j) = jobs.get_mut(&job.id) {
                        let mut gid_idx = self.gid_index.write().await;
                        for old_gid in &j.gids {
                            gid_idx.remove(old_gid);
                        }
                        j.gids = new_gids.clone();
                        for g in j.gids.iter() {
                            gid_idx.insert(g.clone(), j.id.clone());
                        }

                        j.state = DownloadState::Active;
                        j.status = None;
                        j.metadata.updated_at = Utc::now();
                        Some(j.clone())
                    } else {
                        None
                    }
                };

                self.save_now().await?;
                if let Some(job) = job_snapshot {
                    self.emit_job_updated_throttled(&job, true).await;
                }
                if !new_statuses.is_empty() {
                    self.on_aria2_update(new_statuses).await;
                }
            }
        }
        Ok(())
    }

    async fn resume_torrent(&self, job: &Job) -> Result<()> {
        let torrent_bytes = job.torrent.as_ref().map(|t| t.torrent_bytes.clone());

        let magnet = job.torrent.as_ref().map(|t| t.magnet.clone());
        let files_list = job
            .torrent
            .as_ref()
            .map(|t| t.file_indices.clone())
            .unwrap_or_default();
        let dir = Some(job.metadata.target_path.to_string_lossy().to_string());

        let torrent_bytes = match torrent_bytes {
            Some(b) => b,
            None => {
                if let Some(m) = magnet.clone() {
                    match self.torrent_session.get_metadata_only(m.clone()).await {
                        Ok(meta) => meta.torrent_bytes.to_vec(),
                        Err(e) => {
                            error!("Cannot regenerate torrent for job {}: {:?}", job.id, e);
                            return Err(DownloadManagerError::TorrentInitError(format!(
                                "No torrent bytes available to respawn job {}",
                                job.id
                            ))
                            .into());
                        }
                    }
                } else {
                    error!("No torrent bytes or magnet for job {}", job.id);
                    return Err(DownloadManagerError::TorrentInitError(format!(
                        "No torrent bytes available to respawn job {}",
                        job.id
                    ))
                    .into());
                }
            }
        };

        let aria_guard = self.aria.lock().await;
        match aria_guard.add_torrent(torrent_bytes, dir, files_list).await {
            Ok(new_gid) => {
                let new_status = aria_guard.status(&new_gid).await.ok();
                drop(aria_guard);
                let job_snapshot = {
                    let mut jobs = self.jobs.write().await;
                    if let Some(j) = jobs.get_mut(&job.id) {
                        let mut gid_idx = self.gid_index.write().await;
                        for old_gid in &j.gids {
                            gid_idx.remove(old_gid);
                        }
                        j.gids = vec![new_gid.clone()];
                        gid_idx.insert(new_gid, j.id.clone());
                        j.state = DownloadState::Active;
                        j.status = None;
                        j.metadata.updated_at = Utc::now();
                        if let Some(t) = &j.torrent {
                            let mut ih = self.infohash_index.write().await;
                            ih.insert(t.info_hash.clone(), j.id.clone());
                        }
                        Some(j.clone())
                    } else {
                        None
                    }
                };

                self.save_now().await?;
                if let Some(job) = job_snapshot {
                    self.emit_job_updated_throttled(&job, true).await;
                }
                if let Some(status) = new_status {
                    self.on_aria2_update(vec![status]).await;
                }
            }
            Err(e) => {
                error!("Failed to respawn torrent for job {}: {:?}", job.id, e);
                return Err(e.into());
            }
        }

        Ok(())
    }

    pub async fn remove(&self, job_id: &str, delete_files: bool) -> Result<()> {
        let _lifecycle = self.lifecycle.lock().await;
        // Remove the record under lock, then stop aria2 and delete files
        // outside all manager locks.
        let job_opt: Option<Job> = {
            let mut jobs = self.jobs.write().await;
            if let Some(job) = jobs.remove(job_id) {
                let gids = Self::job_gids(&job);

                let mut gid_idx = self.gid_index.write().await;
                for gid in gids.iter() {
                    gid_idx.remove(gid);
                }
                if let Some(t) = &job.torrent {
                    let mut ih = self.infohash_index.write().await;
                    ih.remove(&t.info_hash);
                }

                // Clean up throttle tracking
                let mut last_emit = self.last_emit.write().await;
                last_emit.remove(job_id);

                #[cfg(windows)]
                if let Ok(uuid) = Uuid::parse_str(job_id) {
                    let _ =
                        fit_launcher_ui_automation::controller_manager::ControllerManager::global()
                            .cancel_download(uuid);
                    // Also try to shutdown if we just cancelled the last thing keeping it alive
                    let _ =
                        fit_launcher_ui_automation::controller_manager::ControllerManager::global()
                            .shutdown_if_idle();
                }

                Some(job)
            } else {
                None
            }
        };

        if let Some(job) = job_opt {
            self.remove_job_tasks(&job).await;

            let delete_result = if delete_files {
                Some(
                    remove_downloaded_files(&job)
                        .await
                        .with_context(|| format!("delete downloaded files for job {}", job_id)),
                )
            } else {
                None
            };

            self.save_now().await?;
            let _ = self
                .tauri_handle
                .emit("download::job_removed", job_id.to_string());
            if let Some(result) = delete_result {
                result?;
            }
        }

        Ok(())
    }

    /// Convert an aria2 Status update vector into calls to apply_status_raw
    pub async fn on_aria2_update(&self, statuses: Vec<Status>) {
        for status in statuses {
            let fs = FileStatus {
                gid: Some(status.gid.clone()),
                status: status.status.clone().into(),
                total_length: status.total_length,
                completed_length: status.completed_length,
                download_speed: status.download_speed,
                upload_speed: status.upload_speed,
                files: status.files.clone(),
                info_hash: status.info_hash.clone(),
                error_code: status.error_code.clone(),
                error_message: status.error_message.clone(),
            };
            if fs.status == DownloadState::Error {
                error!(
                    "Download task failed: gid={}, code={:?}, message={:?}",
                    status.gid, fs.error_code, fs.error_message
                );
            }
            if let Err(e) = self.apply_file_status(&status.gid, fs).await {
                error!("apply_file_status failed for gid {}: {:?}", status.gid, e);
            }
        }
    }

    pub async fn apply_status_raw(&self, gid: &str, raw: Value) -> Result<()> {
        let fs = FileStatus {
            gid: raw.get("gid").and_then(|v| v.as_str()).map(String::from),
            status: raw
                .get("status")
                .and_then(|v| v.as_str())
                .map(|s| s.into())
                .unwrap_or_default(),
            total_length: raw
                .get("totalLength")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            completed_length: raw
                .get("completedLength")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            download_speed: raw
                .get("downloadSpeed")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            upload_speed: raw
                .get("uploadSpeed")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            files: raw
                .get("files")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect()
                })
                .unwrap_or_default(),
            info_hash: raw
                .get("infoHash")
                .and_then(|v| v.as_str())
                .map(String::from),
            error_code: raw
                .get("errorCode")
                .and_then(|v| v.as_str())
                .map(String::from),
            error_message: raw
                .get("errorMessage")
                .and_then(|v| v.as_str())
                .map(String::from),
        };
        if fs.status == DownloadState::Error {
            error!(
                "Download task failed: gid={}, code={:?}, message={:?}",
                gid, fs.error_code, fs.error_message
            );
        }
        self.apply_file_status(gid, fs).await
    }

    pub async fn apply_file_status(&self, gid: &str, fs: FileStatus) -> Result<()> {
        let job_id_opt = {
            let idx = self.gid_index.read().await;
            idx.get(gid).cloned()
        };

        if let Some(job_id) = job_id_opt {
            let mut job_infohash_to_insert: Option<(String, JobId)> = None;

            let (job_snapshot, state_changed) = {
                let mut jobs = self.jobs.write().await;
                if let Some(job) = jobs.get_mut(&job_id) {
                    let old_state = job.state.clone();
                    let mut agg = job.status.clone().unwrap_or_default();

                    // A respawn changes GID. Discard statuses from older aria2
                    // tasks before aggregating the current task.
                    agg.per_file
                        .retain(|known_gid, _| job.gids.iter().any(|gid| gid == known_gid));
                    agg.per_file.insert(gid.to_string(), fs.clone());
                    recompute_aggregated_status(&mut agg);

                    let expected_parts = job.ddl.as_ref().map_or(1, |ddl| ddl.files.len());
                    let all_complete = old_state == DownloadState::Complete
                        || all_parts_complete(&job.gids, expected_parts, &agg);
                    let any_active = agg
                        .per_file
                        .values()
                        .any(|item| item.status == DownloadState::Active);
                    let any_waiting = agg
                        .per_file
                        .values()
                        .any(|item| item.status == DownloadState::Waiting);
                    let any_error = agg
                        .per_file
                        .values()
                        .any(|item| item.status == DownloadState::Error);
                    let any_paused = agg
                        .per_file
                        .values()
                        .any(|item| item.status == DownloadState::Paused);

                    // A single completed part cannot complete a multipart job,
                    // and a late aria2 update cannot reactivate a user-paused
                    // job. Completed jobs remain terminal.
                    agg.state = if all_complete {
                        DownloadState::Complete
                    } else if old_state == DownloadState::Paused {
                        DownloadState::Paused
                    } else if any_active {
                        DownloadState::Active
                    } else if any_error {
                        DownloadState::Error
                    } else if any_waiting {
                        DownloadState::Waiting
                    } else if any_paused {
                        DownloadState::Paused
                    } else {
                        DownloadState::Waiting
                    };

                    job.status = Some(agg.clone());
                    job.state = agg.state.clone();
                    job.metadata.updated_at = Utc::now();
                    update_torrent_job_path(job, &fs.files);

                    if let Some(info_hash) = fs.info_hash.clone() {
                        if let Some(t) = job.torrent.as_mut() {
                            t.info_hash = info_hash.clone();
                        } else {
                            job.torrent = Some(TorrentJob {
                                torrent_bytes: Vec::new(),
                                file_indices: Vec::new(),
                                info_hash: info_hash.clone(),
                                torrent_files: Vec::new(),
                                magnet: String::new(),
                            });
                        }
                        job_infohash_to_insert = Some((info_hash, job.id.clone()));
                    }

                    let state_changed = old_state != job.state;
                    (Some(job.clone()), state_changed)
                } else {
                    self.gid_index.write().await.remove(gid);
                    (None, false)
                }
            };

            if let Some((h, id)) = job_infohash_to_insert {
                self.infohash_index.write().await.insert(h, id);
            }
            self.gid_index.write().await.insert(gid.to_string(), job_id);

            if let Some(js) = job_snapshot {
                self.emit_job_updated_throttled(&js, state_changed).await;
                if state_changed && js.state == DownloadState::Complete {
                    let _ = self
                        .tauri_handle
                        .emit("download::job_completed", js.clone());
                }
            }

            self.request_save_debounced().await;
        } else {
            debug!("Received update for unknown gid: {}", gid);
            // A task can be reported between aria2's addUri response and the
            // manager's job/index commit. Do not remove it here: doing so
            // races every multi-file DDL add and makes valid downloads vanish.
            // Startup reconciliation and failed-add cleanup remove genuinely
            // orphaned tasks once ownership is known.
        }

        Ok(())
    }

    /// Return a snapshot of all jobs
    pub async fn all_jobs(&self) -> Vec<Job> {
        self.jobs.read().await.values().cloned().collect()
    }
}

fn all_parts_complete(gids: &[Gid], expected_parts: usize, status: &AggregatedStatus) -> bool {
    expected_parts > 0
        && gids.len() == expected_parts
        && gids.iter().collect::<HashSet<_>>().len() == expected_parts
        && status.total_length > 0
        && gids.iter().all(|gid| {
            status.per_file.get(gid).is_some_and(|file| {
                file.status == DownloadState::Complete
                    && file.total_length > 0
                    && file.completed_length >= file.total_length
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ddl_job(state: DownloadState, gids: &[&str]) -> Job {
        let game = Game {
            title: "Lifecycle Test".to_string(),
            href: "https://example.invalid/lifecycle-test/".to_string(),
            ..Game::default()
        };
        let mut job = Job::new_ddl(
            vec![DirectLink {
                url: "https://example.invalid/part-1.bin".to_string(),
                filename: "part-1.bin".to_string(),
                size: 100,
            }],
            PathBuf::from("/downloads"),
            game,
            PathBuf::from("/downloads/lifecycle-test"),
            None,
        );
        job.state = state;
        job.gids = gids.iter().map(|gid| (*gid).to_string()).collect();
        job
    }

    fn aria_file(path: &str, selected: bool) -> AriaFile {
        AriaFile {
            index: 1,
            path: path.to_string(),
            length: 100,
            completed_length: 50,
            selected,
            uris: Vec::new(),
        }
    }

    #[test]
    fn aggregate_uses_only_present_gid_entries() {
        let mut status = AggregatedStatus::default();
        status.per_file.insert(
            "current".into(),
            FileStatus {
                status: DownloadState::Active,
                total_length: 100,
                completed_length: 50,
                download_speed: 10,
                ..Default::default()
            },
        );

        recompute_aggregated_status(&mut status);

        assert_eq!(status.total_length, 100);
        assert_eq!(status.completed_length, 50);
        assert_eq!(status.progress_percentage, 50.0);
        assert_eq!(status.state, DownloadState::Active);
    }

    #[test]
    fn completion_requires_every_expected_nonempty_part() {
        let gids: Vec<Gid> = vec!["part-1".into(), "part-2".into()];
        let complete = FileStatus {
            status: DownloadState::Complete,
            total_length: 10,
            completed_length: 10,
            ..Default::default()
        };
        let mut progress = AggregatedStatus {
            total_length: 10,
            completed_length: 10,
            per_file: HashMap::from([(gids[0].clone(), complete.clone())]),
            ..Default::default()
        };

        assert!(!all_parts_complete(&gids, 2, &progress));
        assert!(!all_parts_complete(&gids[..1], 2, &progress));

        progress.per_file.insert(gids[1].clone(), complete);
        progress.total_length = 20;
        progress.completed_length = 20;
        assert!(all_parts_complete(&gids, 2, &progress));

        progress.total_length = 0;
        assert!(!all_parts_complete(&gids, 2, &progress));

        let duplicate_gids: Vec<Gid> = vec!["part-1".into(), "part-1".into()];
        progress.total_length = 20;
        assert!(!all_parts_complete(&duplicate_gids, 2, &progress));
    }

    #[test]
    fn reconnect_respawns_only_recoverable_jobs_without_live_tasks() {
        for state in [
            DownloadState::Active,
            DownloadState::Waiting,
            DownloadState::Error,
        ] {
            assert!(should_respawn_after_reconnect(&state, 0));
            assert!(!should_respawn_after_reconnect(&state, 1));
        }

        for state in [
            DownloadState::Paused,
            DownloadState::Complete,
            DownloadState::Installing,
            DownloadState::Removed,
        ] {
            assert!(!should_respawn_after_reconnect(&state, 0));
        }
    }

    #[test]
    fn deterministic_job_identity_is_stable_for_duplicate_game_and_target() {
        let game = Game {
            href: "https://example.invalid/duplicate-game/".to_string(),
            title: "Duplicate Game".to_string(),
            ..Game::default()
        };
        let target = PathBuf::from("/downloads");

        assert_eq!(
            generate_deterministic_job_id(&game, &target),
            generate_deterministic_job_id(&game, &target)
        );
        assert_ne!(
            generate_deterministic_job_id(&game, &target),
            generate_deterministic_job_id(&game, Path::new("/other-downloads"))
        );
    }

    #[test]
    fn restored_active_job_becomes_paused_and_prunes_stale_progress() {
        let mut job = ddl_job(DownloadState::Active, &["live"]);
        job.status = Some(AggregatedStatus {
            total_length: 200,
            completed_length: 125,
            download_speed: 50,
            per_file: HashMap::from([
                (
                    "live".to_string(),
                    FileStatus {
                        status: DownloadState::Active,
                        total_length: 100,
                        completed_length: 25,
                        download_speed: 50,
                        ..Default::default()
                    },
                ),
                (
                    "stale".to_string(),
                    FileStatus {
                        status: DownloadState::Complete,
                        total_length: 100,
                        completed_length: 100,
                        ..Default::default()
                    },
                ),
            ]),
            ..Default::default()
        });

        normalize_loaded_job(&mut job);

        let status = job.status.expect("normalized status");
        assert_eq!(job.state, DownloadState::Paused);
        assert_eq!(status.state, DownloadState::Paused);
        assert_eq!(status.total_length, 100);
        assert_eq!(status.completed_length, 25);
        assert_eq!(status.download_speed, 0);
        assert!(status.per_file.contains_key("live"));
        assert!(!status.per_file.contains_key("stale"));
    }

    #[test]
    fn restored_complete_job_stays_terminal_without_transfer_speed() {
        let mut job = ddl_job(DownloadState::Complete, &["done"]);
        job.status = Some(AggregatedStatus {
            total_length: 100,
            completed_length: 100,
            download_speed: 50,
            upload_speed: 5,
            state: DownloadState::Active,
            per_file: HashMap::from([(
                "done".to_string(),
                FileStatus {
                    status: DownloadState::Complete,
                    total_length: 100,
                    completed_length: 100,
                    download_speed: 50,
                    upload_speed: 5,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        });

        normalize_loaded_job(&mut job);

        let status = job.status.expect("normalized status");
        assert_eq!(job.state, DownloadState::Complete);
        assert_eq!(status.state, DownloadState::Complete);
        assert_eq!(status.download_speed, 0);
        assert_eq!(status.upload_speed, 0);
        assert_eq!(status.per_file["done"].download_speed, 0);
        assert_eq!(status.per_file["done"].upload_speed, 0);
    }

    #[test]
    fn common_root_never_selects_the_configured_target() {
        let target = Path::new("/downloads");
        let files = vec![
            aria_file("/downloads/Game/data/a.bin", true),
            aria_file("/downloads/Game/setup.exe", true),
        ];

        assert_eq!(
            common_download_root(target, &files),
            Some(PathBuf::from("/downloads/Game"))
        );
        assert!(
            common_download_root(target, &[aria_file("/downloads/single.bin", true)]).is_none()
        );
        assert!(!is_safe_child(target, Path::new("/downloads/../outside")));
    }

    #[tokio::test]
    async fn downloaded_files_are_deleted_only_by_the_explicit_delete_path() {
        let target =
            std::env::temp_dir().join(format!("fit-download-remove-{}", uuid::Uuid::new_v4()));
        let job_path = target.join("job");
        tokio::fs::create_dir_all(&job_path).await.unwrap();
        tokio::fs::write(job_path.join("part-1.bin"), b"data")
            .await
            .unwrap();

        let game = Game {
            title: "Removal Test".to_string(),
            href: "https://example.invalid/removal-test/".to_string(),
            ..Game::default()
        };
        let mut job = Job::new_ddl(
            vec![DirectLink {
                url: "https://example.invalid/part-1.bin".to_string(),
                filename: "part-1.bin".to_string(),
                size: 4,
            }],
            target.clone(),
            game,
            job_path.clone(),
            None,
        );
        job.status = Some(AggregatedStatus::default());

        // The manager's remove(false) path deliberately does not call this
        // helper; invoking the helper models the explicit delete-files path.
        remove_downloaded_files(&job).await.unwrap();
        assert!(!job_path.exists());
        assert!(target.exists());
        tokio::fs::remove_dir_all(target).await.unwrap();
    }
}
