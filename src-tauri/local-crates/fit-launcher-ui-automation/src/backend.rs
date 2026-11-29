use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;
use thiserror::Error;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum InstallationBackendKind {
    WindowsController,
    NativePortable,
    WineInteractive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum InstallationStage {
    Prepared,
    Running,
    Cancelling,
    Completed,
    Cancelled,
    Failed,
    Recovering,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct InstallationStatus {
    pub backend: InstallationBackendKind,
    pub stage: InstallationStage,
    pub message: String,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct InstallationRequest {
    pub source_path: String,
    pub destination_path: Option<String>,
    pub prefix_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, PartialEq, Eq)]
pub struct InstallationPlan {
    pub backend: InstallationBackendKind,
    pub source_path: String,
    pub installer_path: Option<String>,
    pub candidate_paths: Vec<String>,
    pub prefix_path: Option<String>,
}

#[derive(Debug, Error)]
pub enum InstallationBackendError {
    #[error("installation source does not exist: {0}")]
    SourceMissing(String),
    #[error("no executable candidate was found in {0}")]
    ExecutableDiscovery(String),
}

/// Shared lifecycle boundary for platform-specific installation implementations.
/// The existing controller, native extraction, and Wine execution paths remain
/// responsible for doing the work; this type gives them the same typed state
/// vocabulary for progress, cancellation, completion, and recovery.
pub trait InstallerBackend: Send + Sync {
    fn kind(&self) -> InstallationBackendKind;
    fn prepare(
        &self,
        request: &InstallationRequest,
    ) -> Result<InstallationPlan, InstallationBackendError>;

    fn start(&self, plan: &InstallationPlan) -> InstallationStatus {
        InstallationStatus {
            backend: plan.backend,
            stage: InstallationStage::Running,
            message: "Installation started".to_string(),
            exit_code: None,
        }
    }

    fn status(
        &self,
        plan: &InstallationPlan,
        stage: InstallationStage,
        message: String,
        exit_code: Option<i32>,
    ) -> InstallationStatus {
        InstallationStatus {
            backend: plan.backend,
            stage,
            message,
            exit_code,
        }
    }

    fn cancel(&self, plan: &InstallationPlan) -> InstallationStatus {
        self.status(
            plan,
            InstallationStage::Cancelled,
            "Installation cancelled".to_string(),
            None,
        )
    }

    fn finish(
        &self,
        plan: &InstallationPlan,
        success: bool,
        exit_code: Option<i32>,
    ) -> InstallationStatus {
        self.status(
            plan,
            if success {
                InstallationStage::Completed
            } else {
                InstallationStage::Failed
            },
            if success {
                "Installation completed"
            } else {
                "Installation failed"
            }
            .to_string(),
            exit_code,
        )
    }

    fn recover(&self, plan: &InstallationPlan, message: String) -> InstallationStatus {
        self.status(plan, InstallationStage::Recovering, message, None)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WindowsControllerBackend;

#[derive(Debug, Clone, Copy)]
pub struct NativeArchiveBackend;

#[derive(Debug, Clone, Copy)]
pub struct WineInteractiveBackend;

#[derive(Debug, Clone, Copy)]
pub struct ManualInstallerBackend;

impl InstallerBackend for WindowsControllerBackend {
    fn kind(&self) -> InstallationBackendKind {
        InstallationBackendKind::WindowsController
    }

    fn prepare(
        &self,
        request: &InstallationRequest,
    ) -> Result<InstallationPlan, InstallationBackendError> {
        prepare_plan(self.kind(), request)
    }
}

impl InstallerBackend for NativeArchiveBackend {
    fn kind(&self) -> InstallationBackendKind {
        InstallationBackendKind::NativePortable
    }

    fn prepare(
        &self,
        request: &InstallationRequest,
    ) -> Result<InstallationPlan, InstallationBackendError> {
        prepare_plan(self.kind(), request)
    }
}

impl InstallerBackend for WineInteractiveBackend {
    fn kind(&self) -> InstallationBackendKind {
        InstallationBackendKind::WineInteractive
    }

    fn prepare(
        &self,
        request: &InstallationRequest,
    ) -> Result<InstallationPlan, InstallationBackendError> {
        prepare_plan(self.kind(), request)
    }
}

impl InstallerBackend for ManualInstallerBackend {
    fn kind(&self) -> InstallationBackendKind {
        InstallationBackendKind::NativePortable
    }

    fn prepare(
        &self,
        request: &InstallationRequest,
    ) -> Result<InstallationPlan, InstallationBackendError> {
        prepare_plan(self.kind(), request)
    }
}

pub fn backend_for_path(path: &Path) -> Box<dyn InstallerBackend> {
    match select_backend(path) {
        InstallationBackendKind::WindowsController => Box::new(WindowsControllerBackend),
        InstallationBackendKind::WineInteractive => Box::new(WineInteractiveBackend),
        InstallationBackendKind::NativePortable => Box::new(NativeArchiveBackend),
    }
}

pub fn prepare_installation(
    request: &InstallationRequest,
) -> Result<InstallationPlan, InstallationBackendError> {
    backend_for_path(Path::new(&request.source_path)).prepare(request)
}

fn prepare_plan(
    backend: InstallationBackendKind,
    request: &InstallationRequest,
) -> Result<InstallationPlan, InstallationBackendError> {
    let source = PathBuf::from(&request.source_path);
    if !source.is_dir() {
        return Err(InstallationBackendError::SourceMissing(
            request.source_path.clone(),
        ));
    }

    let installer_path = find_installer(&source);
    let candidate_paths = find_executable_candidates(&source);
    if installer_path.is_none() && candidate_paths.is_empty() {
        return Err(InstallationBackendError::ExecutableDiscovery(
            request.source_path.clone(),
        ));
    }

    Ok(InstallationPlan {
        backend,
        source_path: request.source_path.clone(),
        installer_path: installer_path.map(|path| path.display().to_string()),
        candidate_paths: candidate_paths
            .into_iter()
            .map(|path| path.display().to_string())
            .collect(),
        prefix_path: request.prefix_path.clone(),
    })
}

fn find_installer(path: &Path) -> Option<PathBuf> {
    ["setup.exe", "setup-fixed-ost.exe", "setup-FIXED.exe"]
        .into_iter()
        .map(|name| path.join(name))
        .find(|candidate| candidate.is_file())
}

fn find_executable_candidates(path: &Path) -> Vec<PathBuf> {
    let mut stack = vec![(path.to_path_buf(), 0_u8)];
    let mut candidates = Vec::new();
    while let Some((directory, depth)) = stack.pop() {
        if depth > 3 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                stack.push((entry_path, depth + 1));
                continue;
            }
            let is_windows_executable = entry_path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
            #[cfg(unix)]
            let is_native_executable = entry
                .metadata()
                .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
                .unwrap_or(false);
            #[cfg(not(unix))]
            let is_native_executable = false;
            if !(is_windows_executable || is_native_executable) {
                continue;
            }
            let name = entry_path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_lowercase();
            if !["setup", "install", "unins", "uninstall", "update"]
                .iter()
                .any(|excluded| name.contains(excluded))
            {
                candidates.push(entry_path);
            }
        }
    }
    candidates.sort_by_key(|path| std::cmp::Reverse(path.metadata().map(|m| m.len()).unwrap_or(0)));
    candidates
}

pub fn select_backend(path: &Path) -> InstallationBackendKind {
    #[cfg(windows)]
    {
        let _ = path;
        return InstallationBackendKind::WindowsController;
    }

    #[cfg(not(windows))]
    {
        if path.join("setup.exe").is_file()
            || path.join("setup-fixed-ost.exe").is_file()
            || path.join("setup-FIXED.exe").is_file()
        {
            InstallationBackendKind::WineInteractive
        } else {
            InstallationBackendKind::NativePortable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_plan_selects_wine_for_windows_setup() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-installer-backend-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create installer root");
        std::fs::write(root.join("setup.exe"), b"test").expect("create setup marker");

        #[cfg(not(windows))]
        assert_eq!(
            select_backend(&root),
            InstallationBackendKind::WineInteractive
        );
        let plan = prepare_installation(&InstallationRequest {
            source_path: root.display().to_string(),
            destination_path: None,
            prefix_path: Some("/tmp/fit-launcher-prefix".into()),
        })
        .expect("prepare setup plan");
        assert_eq!(
            plan.installer_path.as_deref(),
            Some(root.join("setup.exe").to_str().unwrap())
        );
        assert!(plan.candidate_paths.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn installer_plan_discovers_native_candidates() {
        let root = std::env::temp_dir().join(format!(
            "fit-launcher-installer-candidates-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create candidate root");
        let candidate = root.join("game");
        std::fs::write(&candidate, b"test").expect("create candidate");
        #[cfg(unix)]
        {
            let mut permissions = std::fs::metadata(&candidate)
                .expect("candidate metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&candidate, permissions).expect("make candidate executable");
        }
        let plan = prepare_installation(&InstallationRequest {
            source_path: root.display().to_string(),
            destination_path: None,
            prefix_path: None,
        })
        .expect("prepare portable plan");
        assert_eq!(plan.candidate_paths, vec![candidate.display().to_string()]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn installer_backend_exposes_typed_lifecycle_transitions() {
        let backend = NativeArchiveBackend;
        let plan = InstallationPlan {
            backend: backend.kind(),
            source_path: "/tmp/game".into(),
            installer_path: None,
            candidate_paths: vec!["/tmp/game/game".into()],
            prefix_path: None,
        };
        assert_eq!(backend.start(&plan).stage, InstallationStage::Running);
        assert_eq!(backend.cancel(&plan).stage, InstallationStage::Cancelled);
        assert_eq!(
            backend.finish(&plan, true, Some(0)).stage,
            InstallationStage::Completed
        );
        assert_eq!(
            backend.recover(&plan, "rescan".to_string()).stage,
            InstallationStage::Recovering
        );
    }
}
