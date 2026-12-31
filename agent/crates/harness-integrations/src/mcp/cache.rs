//! Per-manager cache of converged MCP reconciliations. The 60-second
//! maintenance loop reconciles every installed harness; when the manifest,
//! config file and reconcile input are byte-for-byte unchanged from a previous
//! successful pass, a metadata fingerprint hit returns the no-op summary
//! without re-reading either file or re-parsing JSONC/TOML.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::SystemTime,
};

use crate::{
    catalog::AgentId,
    fingerprint::{PathState, file_digest, path_state, racy_since},
};

use super::{
    paths::resolve_agent_mcp_config_path,
    types::{AgentScope, McpServer, ReconcileInput},
};

/// How the effective config path was selected; catalog-derived paths can move
/// when environment variables or candidate files change without the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathOrigin {
    Explicit,
    Recorded,
    Catalog,
}

#[derive(Debug, Clone)]
struct Entry {
    server: McpServer,
    aliases: Vec<String>,
    explicit_config_path: Option<PathBuf>,
    path_origin: PathOrigin,
    manifest_state: PathState,
    manifest_digest: [u8; 32],
    config_path: PathBuf,
    config_state: PathState,
    config_digest: [u8; 32],
    verified_at: SystemTime,
}

#[derive(Debug, Default)]
pub(crate) struct ReconcileCache {
    entries: Mutex<HashMap<(AgentId, String), Entry>>,
}

impl ReconcileCache {
    fn lock(&self) -> MutexGuard<'_, HashMap<(AgentId, String), Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True only when the last successful pass converged this exact input and
    /// both the manifest and its effective config path are still unchanged.
    pub(crate) fn lookup(&self, workspace_dir: &Path, input: &ReconcileInput) -> bool {
        let key = (input.agent, input.server.name.clone());
        let entry = self.lock().get(&key).cloned();
        let Some(entry) = entry else {
            return false;
        };
        if entry.server != input.server
            || entry.aliases != input.aliases
            || entry.explicit_config_path != input.config_path
        {
            return false;
        }
        if entry.path_origin == PathOrigin::Catalog
            && resolve_agent_mcp_config_path(input.agent, AgentScope::System)
                .ok()
                .as_deref()
                != Some(entry.config_path.as_path())
        {
            return false;
        }
        let manifest_path = workspace_dir.join("manifest.json");
        let manifest_state = path_state(&manifest_path);
        if manifest_state != entry.manifest_state {
            return false;
        }
        let config_state = path_state(&entry.config_path);
        if config_state != entry.config_state {
            return false;
        }
        // A write in the same timestamp tick can keep every metadata field
        // equal; verify those recent files by content before trusting them.
        let manifest_racy = racy_since(&manifest_state, entry.verified_at);
        if manifest_racy && file_digest(&manifest_path) != Some(entry.manifest_digest) {
            return false;
        }
        let config_racy = racy_since(&config_state, entry.verified_at);
        if config_racy && file_digest(&entry.config_path) != Some(entry.config_digest) {
            return false;
        }
        if manifest_racy || config_racy {
            // Content matched, so this entry is safe to promote once the file's
            // coarse timestamp is older than the window.
            let mut entries = self.lock();
            if let Some(stored) = entries.get_mut(&key)
                && stored.verified_at == entry.verified_at
                && stored.config_path == entry.config_path
                && stored.manifest_digest == entry.manifest_digest
                && stored.config_digest == entry.config_digest
            {
                stored.verified_at = SystemTime::now();
            }
        }
        true
    }

    /// Records the post-apply filesystem state for one converged input.
    pub(crate) fn store(
        &self,
        workspace_dir: &Path,
        input: &ReconcileInput,
        config_path: &Path,
        path_origin: PathOrigin,
    ) {
        let manifest_path = workspace_dir.join("manifest.json");
        // Snapshot, read and snapshot again: if the file changed while we
        // hashed it, drop the entry instead of pairing new metadata with old
        // bytes. A same-tick edit still lands inside the racy window and is
        // content-checked on the next lookup.
        let manifest_before = path_state(&manifest_path);
        let manifest_digest = file_digest(&manifest_path);
        let manifest_state = path_state(&manifest_path);
        let config_before = path_state(config_path);
        let config_digest = file_digest(config_path);
        let config_state = path_state(config_path);
        // A converged pass always leaves both files present. Caching a missing
        // or unreadable path could hide a failed/partial write from the next pass.
        if manifest_before != manifest_state || config_before != config_state {
            self.invalidate(input);
            return;
        }
        if !matches!(
            (&manifest_state, &config_state),
            (PathState::Present { .. }, PathState::Present { .. })
        ) {
            self.invalidate(input);
            return;
        }
        let (Some(manifest_digest), Some(config_digest)) = (manifest_digest, config_digest) else {
            self.invalidate(input);
            return;
        };
        let verified_at = SystemTime::now();
        let entry = Entry {
            server: input.server.clone(),
            aliases: input.aliases.clone(),
            explicit_config_path: input.config_path.clone(),
            path_origin,
            manifest_state,
            manifest_digest,
            config_path: config_path.to_path_buf(),
            config_state,
            config_digest,
            verified_at,
        };
        let key = (input.agent, input.server.name.clone());
        self.lock().insert(key, entry);
    }

    pub(crate) fn invalidate(&self, input: &ReconcileInput) {
        let key = (input.agent, input.server.name.clone());
        self.lock().remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs, path::Path};

    use crate::{AgentId, McpManager};

    use super::super::types::{McpServer, McpServerSpec, ReconcileInput};
    use super::{PathOrigin, ReconcileCache};

    fn input(path: &Path, port: u16) -> ReconcileInput {
        let mut input = ReconcileInput::new(
            McpServer {
                name: "browseros-neo".into(),
                spec: McpServerSpec::Http {
                    url: format!("http://127.0.0.1:{port}/mcp"),
                    headers: BTreeMap::new(),
                },
            },
            AgentId::Cursor,
        );
        input.config_path = Some(path.to_path_buf());
        input.aliases = vec!["BrowserClaw".into()];
        input
    }

    #[test]
    fn hit_requires_unchanged_manifest_config_and_input() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("state");
        fs::create_dir_all(&workspace)?;
        let manifest = workspace.join("manifest.json");
        let config = root.path().join("cursor.json");
        fs::write(&manifest, "{}\n")?;
        fs::write(&config, "first")?;

        let cache = ReconcileCache::default();
        let request = input(&config, 9001);
        assert!(!cache.lookup(&workspace, &request));
        cache.store(&workspace, &request, &config, PathOrigin::Explicit);
        assert!(cache.lookup(&workspace, &request));

        fs::write(&config, "second")?;
        assert!(!cache.lookup(&workspace, &request));
        cache.store(&workspace, &request, &config, PathOrigin::Explicit);
        assert!(cache.lookup(&workspace, &request));

        fs::write(&manifest, "[]\n")?;
        assert!(!cache.lookup(&workspace, &request));
        cache.store(&workspace, &request, &config, PathOrigin::Explicit);
        assert!(cache.lookup(&workspace, &request));

        fs::remove_file(&config)?;
        assert!(!cache.lookup(&workspace, &request));
        // A missing config is never cached as converged; the next pass must repair it.
        cache.store(&workspace, &request, &config, PathOrigin::Explicit);
        assert!(!cache.lookup(&workspace, &request));
        fs::write(&config, "third")?;
        cache.store(&workspace, &request, &config, PathOrigin::Explicit);
        assert!(cache.lookup(&workspace, &request));

        let mut changed = input(&config, 9002);
        assert!(!cache.lookup(&workspace, &changed));
        changed = input(&config, 9001);
        changed.aliases.push("BrowserOS neo".into());
        assert!(!cache.lookup(&workspace, &changed));

        // Cloning a manager keeps the shared cache (the server clones per pass).
        let manager = McpManager::new(&workspace);
        let _clone = manager.clone();
        Ok(())
    }
}
