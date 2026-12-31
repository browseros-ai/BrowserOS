//! Exercises background reconciliation through the same interface as the server,
//! using real config files to detect lost comments, options or unrelated entries.
use harness_integrations::{AgentId, McpManager, McpServer, McpServerSpec, ReconcileInput};
use std::{collections::BTreeMap, fs, path::Path};

fn input(agent: AgentId, path: &Path, port: u16) -> ReconcileInput {
    let mut input = ReconcileInput::new(
        McpServer {
            name: "browseros-neo".into(),
            spec: McpServerSpec::Http {
                url: format!("http://127.0.0.1:{port}/mcp"),
                headers: BTreeMap::new(),
            },
        },
        agent,
    );
    input.config_path = Some(path.into());
    input.aliases = vec!["BrowserClaw".into(), "BrowserOS neo".into()];
    input
}

#[test]
fn existing_config_changes_only_its_endpoint_port() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("cursor.json");
    manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    let customized = "{\n  // keep me\n  \"mcpServers\": {\n    \"browseros-neo\": {\"url\": \"http://127.0.0.1:9001/mcp\", \"disabled\": true, \"timeout\": 123, \"headers\": {\"X-Custom\": \"keep\"}},\n    \"other\": {\"url\": \"http://127.0.0.1:9001/other\"}\n  }\n}\n";
    fs::write(&config, customized)?;
    let modified = fs::metadata(&config)?.modified()?;
    manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert_eq!(fs::read_to_string(&config)?, customized);
    assert_eq!(fs::metadata(&config)?.modified()?, modified);
    let updated = manager.reconcile(input(AgentId::Cursor, &config, 9002))?;
    assert!(updated.updated);
    assert_eq!(
        fs::read_to_string(&config)?,
        customized.replace("9001/mcp", "9002/mcp")
    );
    let manifest_modified = fs::metadata(root.path().join("state/manifest.json"))?.modified()?;
    manager.reconcile(input(AgentId::Cursor, &config, 9002))?;
    assert_eq!(
        fs::metadata(root.path().join("state/manifest.json"))?.modified()?,
        manifest_modified
    );
    Ok(())
}

#[test]
fn opencode_reconcile_targets_mcp_servers_and_preserves_a_bom()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("opencode.jsonc");
    let raw = "\u{feff}{\n  // keep me\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": {\n    \"servers\": {\n      \"browseros-neo\": {\n        \"type\": \"remote\",\n        \"url\": \"http://127.0.0.1:9001/mcp\",\n        \"enabled\": true,\n        \"headers\": { \"X-Custom\": \"keep\" }\n      }\n    }\n  },\n  \"tail\": true\n}\n";
    fs::write(&config, raw)?;
    let unchanged = manager.reconcile(input(AgentId::OpenCode, &config, 9001))?;
    assert!(unchanged.connected);
    assert!(!unchanged.updated);
    assert_eq!(fs::read_to_string(&config)?, raw);
    let updated = manager.reconcile(input(AgentId::OpenCode, &config, 9002))?;
    assert!(updated.updated);
    assert_eq!(
        fs::read_to_string(&config)?,
        raw.replace(":9001/", ":9002/")
    );
    let configured = fs::read_to_string(&config)?;
    let root = jsonc_parser::cst::CstRootNode::parse(
        configured.trim_start_matches('\u{feff}'),
        &jsonc_parser::ParseOptions::default(),
    )?;
    let parsed: serde_json::Value = root
        .object_value()
        .and_then(|object| object.to_serde_value())
        .ok_or("opencode config root is not an object")?;
    assert!(parsed["mcp"].get("browseros-neo").is_none());
    Ok(())
}

#[test]
fn opencode_reconcile_creates_mcp_servers_from_a_bom_only_file()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("opencode.jsonc");
    fs::write(&config, "\u{feff}")?;
    let summary = manager.reconcile(input(AgentId::OpenCode, &config, 9010))?;
    assert!(summary.created);
    let configured = fs::read_to_string(&config)?;
    assert!(configured.starts_with('\u{feff}'));
    let parsed: serde_json::Value =
        serde_json::from_str(configured.trim_start_matches('\u{feff}'))?;
    assert_eq!(
        parsed["mcp"]["servers"]["browseros-neo"]["url"],
        "http://127.0.0.1:9010/mcp"
    );
    assert!(parsed["mcp"].get("browseros-neo").is_none());
    Ok(())
}

#[test]
fn preserves_toml_options_and_adopts_alias_without_renaming()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("config.toml");
    let raw = "# settings\nmodel = \"custom\"\n[mcp_servers.\"BrowserClaw\"]\nurl = \"http://127.0.0.1:9001/mcp?tag=keep#anchor\" # endpoint\nenabled = false\nstartup_timeout_sec = 42\nhttp_headers = { X = \"keep\" }\n";
    fs::write(&config, raw)?;
    assert!(
        manager
            .reconcile(input(AgentId::Codex, &config, 9001))?
            .connected
    );
    assert_eq!(fs::read_to_string(&config)?, raw);
    assert!(
        manager
            .reconcile(input(AgentId::Codex, &config, 9002))?
            .updated
    );
    assert_eq!(
        fs::read_to_string(&config)?,
        raw.replace(":9001/", ":9002/")
    );
    Ok(())
}

#[test]
fn preserves_bridge_arguments_and_foreign_endpoints() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("cursor.json");
    let raw = r#"{"mcpServers":{"browseros-neo":{"command":"npx","args":["mcp-remote","http://127.0.0.1:9001/mcp","--header","X: keep"],"env":{"KEEP":"yes"}}}}"#;
    fs::write(&config, raw)?;
    assert!(
        manager
            .reconcile(input(AgentId::Cursor, &config, 9002))?
            .updated
    );
    assert_eq!(
        fs::read_to_string(&config)?,
        raw.replace(":9001/", ":9002/")
    );
    for url in [
        "https://example.com/mcp",
        "http://127.0.0.1:9001/custom",
        "http://user@127.0.0.1:9001/mcp",
    ] {
        let custom = raw.replace("http://127.0.0.1:9001/mcp", url);
        fs::write(&config, &custom)?;
        assert!(
            !manager
                .reconcile(input(AgentId::Cursor, &config, 9002))?
                .connected
        );
        assert_eq!(fs::read_to_string(&config)?, custom);
    }
    Ok(())
}

#[test]
fn recorded_paths_and_multiple_agents_recover_independently()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let configs = [
        (AgentId::Codex, "custom.toml"),
        (AgentId::Cursor, "custom.json"),
    ];
    for (agent, path) in configs {
        assert!(
            manager
                .reconcile(input(agent, &root.path().join(path), 9001))?
                .created
        );
    }
    // One migrated manifest entry must not hide another app's old port. A later
    // pass resolves the recorded path even without an explicit path override.
    for (agent, path) in configs {
        let mut request = input(agent, &root.path().join(path), 9002);
        request.config_path = None;
        assert!(manager.reconcile(request)?.updated);
        assert!(fs::read_to_string(root.path().join(path))?.contains(":9002/mcp"));
    }
    Ok(())
}

#[test]
fn disconnects_unrecorded_local_entry_without_touching_foreign_entries()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("custom.json");
    let raw = r#"{"mcpServers":{"browseros-neo":{"url":"http://127.0.0.1:9011/mcp","headers":{"X":"keep"}},"BrowserClaw":{"url":"https://example.com/mcp"}},"keep":true}"#;
    fs::write(&config, raw)?;
    let mut request = harness_integrations::DisconnectInput::new("browseros-neo", AgentId::Cursor);
    request.config_path = Some(config.clone());
    request.unmanaged_endpoint = Some("http://127.0.0.1/mcp".into());
    assert!(manager.disconnect(request.clone())?.unlinked);
    let remaining = fs::read_to_string(&config)?;
    assert!(!remaining.contains("browseros-neo"));
    assert!(remaining.contains("https://example.com/mcp"));
    request.server_name = "BrowserClaw".into();
    assert!(!manager.disconnect(request)?.unlinked);
    assert_eq!(fs::read_to_string(&config)?, remaining);
    assert!(!root.path().join("state/manifest.json").exists());
    Ok(())
}

#[test]
fn repairs_all_local_aliases_even_beside_a_foreign_canonical_entry()
-> Result<(), Box<dyn std::error::Error>> {
    for (agent, file, raw) in [
        (
            AgentId::Cursor,
            "cursor.json",
            r#"{"mcpServers":{"browseros-neo":{"url":"http://127.0.0.1:9001/mcp","disabled":false},"BrowserClaw":{"url":"http://127.0.0.1:9001/mcp","headers":{"X":"keep"}}}}"#,
        ),
        (
            AgentId::Codex,
            "codex.toml",
            "[mcp_servers.browseros-neo]\nurl = \"http://127.0.0.1:9001/mcp\"\nenabled = false\n[mcp_servers.BrowserClaw]\nurl = \"http://127.0.0.1:9001/mcp\"\nhttp_headers = { X = \"keep\" }\n",
        ),
    ] {
        let root = tempfile::tempdir()?;
        let manager = McpManager::new(root.path().join("state"));
        let path = root.path().join(file);
        fs::write(&path, raw)?;
        assert!(manager.reconcile(input(agent, &path, 9002))?.updated);
        assert_eq!(fs::read_to_string(&path)?, raw.replace(":9001/", ":9002/"));
        assert_eq!(manager.list_links(Default::default())?.len(), 2);
        let modified = fs::metadata(&path)?.modified()?;
        assert!(!manager.reconcile(input(agent, &path, 9002))?.updated);
        assert_eq!(fs::metadata(&path)?.modified()?, modified);
        // A customized canonical endpoint cannot shadow the older local entry.
        let foreign = raw.replacen("http://127.0.0.1:9001/mcp", "https://example.com/mcp", 1);
        fs::write(&path, &foreign)?;
        assert!(manager.reconcile(input(agent, &path, 9003))?.updated);
        assert_eq!(
            fs::read_to_string(&path)?,
            foreign.replace(":9001/", ":9003/")
        );
    }
    Ok(())
}

#[test]
fn unchanged_passes_hit_cache_while_external_edits_and_deletions_heal()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let state = root.path().join("state");
    let manager = McpManager::new(&state);
    let config = root.path().join("cursor.json");
    assert!(
        manager
            .reconcile(input(AgentId::Cursor, &config, 9001))?
            .created
    );
    // The repeating 60-second pass sees the same input and file metadata.
    let cached = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(cached.connected && !cached.created && !cached.updated);

    // Deleting the config misses the metadata cache and regenerates it.
    fs::remove_file(&config)?;
    let recreated = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(recreated.created);
    assert!(fs::read_to_string(&config)?.contains("http://127.0.0.1:9001/mcp"));

    // A same-input pass after recreation records the new inode.
    assert!(
        manager
            .reconcile(input(AgentId::Cursor, &config, 9001))?
            .connected
    );

    // External endpoint edit is preserved on an unrelated pass, then repaired
    // when the requested port changes; user options survive.
    let customized = "{\"custom\":1,\"mcpServers\":{\"browseros-neo\":{\"url\":\"http://127.0.0.1:9001/mcp\",\"disabled\":true}}}\n";
    fs::write(&config, customized)?;
    let preserved = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(preserved.connected && !preserved.updated);
    assert_eq!(fs::read_to_string(&config)?, customized);
    // Change length as well as content so the metadata miss is deterministic
    // even on filesystems with coarse timestamps.
    let foreign_port = customized
        .replace("\"custom\":1", "\"custom\":1,\"edited\":true")
        .replace(":9001/", ":9042/");
    fs::write(&config, &foreign_port)?;
    let repaired = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(repaired.updated);
    assert_eq!(
        fs::read_to_string(&config)?,
        customized.replace("\"custom\":1", "\"custom\":1,\"edited\":true")
    );

    // Deleting the manifest misses and re-adopts the existing config entry.
    fs::remove_file(state.join("manifest.json"))?;
    let readopted = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(readopted.connected);
    assert!(state.join("manifest.json").exists());
    assert_eq!(manager.list_links(Default::default())?.len(), 1);
    Ok(())
}

#[test]
fn same_size_rewrite_in_the_same_tick_is_content_checked() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let manager = McpManager::new(root.path().join("state"));
    let config = root.path().join("cursor.json");
    let raw = r#"{"mcpServers":{"browseros-neo":{"url":"http://127.0.0.1:9001/mcp","x":1}}}"#;
    fs::write(&config, raw)?;
    assert!(
        manager
            .reconcile(input(AgentId::Cursor, &config, 9001))?
            .connected
    );

    // Same byte length, same inode and possibly the same timestamp tick:
    // metadata alone cannot see this edit, so the cache verifies content.
    let edited = raw.replace(":9001/", ":9002/");
    assert_eq!(raw.len(), edited.len());
    fs::write(&config, &edited)?;
    let repaired = manager.reconcile(input(AgentId::Cursor, &config, 9001))?;
    assert!(repaired.updated);
    assert_eq!(fs::read_to_string(&config)?, raw);
    Ok(())
}
