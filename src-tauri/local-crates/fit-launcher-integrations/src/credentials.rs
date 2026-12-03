//! Windows uses WinCred
//! Linux uses both keyutils and secret service
//! macOS uses Keychain

use crate::debrid::DebridProvider;
use keyring::Entry;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::time::Instant;
use tracing::info;

const SERVICE_NAME: &str = "fit-launcher";

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CredentialStatus {
    pub provider: DebridProvider,
    pub has_credential: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CredentialInfo {
    pub configured_providers: Vec<DebridProvider>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, thiserror::Error)]
pub enum CredentialError {
    #[error("Keyring error: {0}")]
    KeyringError(String),

    #[error("Credential not found")]
    NotFound,
}

fn entry_for(provider: DebridProvider) -> Result<Entry, CredentialError> {
    let key = format!("debrid-{}", provider.to_string().to_lowercase());
    Entry::new(SERVICE_NAME, &key).map_err(|e| CredentialError::KeyringError(e.to_string()))
}

pub fn store(provider: DebridProvider, api_key: &str) -> Result<(), CredentialError> {
    entry_for(provider)?
        .set_password(api_key)
        .map_err(|e| CredentialError::KeyringError(e.to_string()))?;
    info!("Stored API key for {:?}", provider);
    Ok(())
}

pub fn get(provider: DebridProvider) -> Result<String, CredentialError> {
    entry_for(provider)?.get_password().map_err(|e| match e {
        keyring::Error::NoEntry => CredentialError::NotFound,
        _ => CredentialError::KeyringError(e.to_string()),
    })
}

pub fn exists(provider: DebridProvider) -> bool {
    get(provider).is_ok()
}

pub fn remove(provider: DebridProvider) -> Result<(), CredentialError> {
    entry_for(provider)?
        .delete_credential()
        .map_err(|e| CredentialError::KeyringError(e.to_string()))?;
    info!("Removed API key for {:?}", provider);
    Ok(())
}

pub fn list_configured() -> Vec<DebridProvider> {
    DebridProvider::all()
        .into_iter()
        .filter(|p| exists(*p))
        .collect()
}

async fn run_keyring<T, F>(operation: &'static str, task: F) -> Result<T, CredentialError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, CredentialError> + Send + 'static,
{
    let started_at = Instant::now();
    let (worker_thread, result) =
        tauri::async_runtime::spawn_blocking(move || (std::thread::current().id(), task()))
            .await
            .map_err(|error| {
                CredentialError::KeyringError(format!("credential worker failed: {error}"))
            })?;

    info!(
        target: "fit_launcher::credentials",
        operation,
        worker_thread = ?worker_thread,
        elapsed_ms = started_at.elapsed().as_millis() as u64,
        "credential operation completed"
    );
    result
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_store(
    provider: DebridProvider,
    api_key: String,
) -> Result<(), CredentialError> {
    run_keyring("store", move || store(provider, &api_key)).await
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_get(provider: DebridProvider) -> Result<String, CredentialError> {
    run_keyring("get", move || get(provider)).await
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_exists(provider: DebridProvider) -> Result<bool, CredentialError> {
    run_keyring("exists", move || Ok(exists(provider))).await
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_remove(provider: DebridProvider) -> Result<(), CredentialError> {
    run_keyring("remove", move || remove(provider)).await
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_status(
    provider: DebridProvider,
) -> Result<CredentialStatus, CredentialError> {
    run_keyring("status", move || {
        Ok(CredentialStatus {
            provider,
            has_credential: exists(provider),
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub async fn credentials_list() -> Result<CredentialInfo, CredentialError> {
    run_keyring("list", || {
        Ok(CredentialInfo {
            configured_providers: list_configured(),
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::run_keyring;

    #[test]
    fn blocking_keyring_work_runs_off_the_calling_thread() {
        let caller_thread = std::thread::current().id();
        let worker_thread =
            tauri::async_runtime::block_on(run_keyring("test", || Ok(std::thread::current().id())))
                .expect("blocking worker should return its thread id");

        assert_ne!(caller_thread, worker_thread);
    }
}
