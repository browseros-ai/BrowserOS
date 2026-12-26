//! Private file storage for `<data_dir>/connectors.json` (mode 0600 on Unix).
//!
//! Stores the random per-install provider user id beside the optional provider project key,
//! written via [`JsonStore::write_json_private`] so no other OS user can read it even
//! between write and rename. Parse errors are never logged verbatim because serde error
//! messages can quote credential bytes.

use crate::{error::AppResult, services::billing::Secret, storage::JsonStore};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const CONNECTORS_FILE: &str = "connectors.json";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectorsFile {
    provider_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
}

/// Decoded contents of `connectors.json`, keeping the key inside [`Secret`].
#[derive(Clone, Debug)]
pub(crate) struct StoredCredentials {
    pub provider_user_id: String,
    pub api_key: Option<Secret>,
}

#[derive(Clone, Debug)]
pub(crate) struct KeyStore {
    json: JsonStore,
}

impl KeyStore {
    #[must_use]
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            json: JsonStore::new(data_dir),
        }
    }

    /// Reads `connectors.json` synchronously at `Connectors::new` so `configured()` and the
    /// persisted `provider_user_id` are immediately available without an async constructor.
    #[must_use]
    pub fn load_sync(&self) -> Option<StoredCredentials> {
        let abs = self.json.root().join(CONNECTORS_FILE);
        let raw = match std::fs::read_to_string(&abs) {
            Ok(raw) => raw,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => {
                tracing::warn!(
                    file = CONNECTORS_FILE,
                    "connectors file unreadable; ignoring it"
                );
                return None;
            }
        };
        match serde_json::from_str::<ConnectorsFile>(&raw) {
            Ok(file) if !file.provider_user_id.trim().is_empty() => Some(StoredCredentials {
                provider_user_id: file.provider_user_id,
                api_key: file
                    .api_key
                    .filter(|k| !k.trim().is_empty())
                    .map(Secret::new),
            }),
            // Never log serde errors here: they can quote raw file bytes containing the key.
            _ => {
                tracing::warn!(
                    file = CONNECTORS_FILE,
                    "connectors file invalid; ignoring it"
                );
                None
            }
        }
    }

    pub async fn save(&self, provider_user_id: &str, api_key: Option<&Secret>) -> AppResult<()> {
        let payload = ConnectorsFile {
            provider_user_id: provider_user_id.to_string(),
            api_key: api_key.map(|secret| secret.expose().to_string()),
        };
        self.json
            .write_json_private(CONNECTORS_FILE, &payload)
            .await
    }

    #[must_use]
    pub fn file_path(&self) -> PathBuf {
        Path::new(self.json.root()).join(CONNECTORS_FILE)
    }
}
