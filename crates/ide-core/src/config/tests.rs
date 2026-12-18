//! Config tests.

use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "rush-projsettings-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn ui_prefs_accessibility_defaults_and_round_trip() {
    let prefs = UiPrefs::default();
    assert!(!prefs.high_contrast);
    assert_eq!(prefs.text_scale, 1.0);
    // Old configs without the fields still deserialize (serde defaults).
    let parsed: UiPrefs = serde_json::from_str("{}").unwrap();
    assert!(!parsed.high_contrast);
    assert_eq!(parsed.text_scale, 1.0);
    // New fields round-trip.
    let mut edited = UiPrefs {
        high_contrast: true,
        text_scale: 1.25,
        open_files: vec![PathBuf::from("C:/proj/a.rs")],
        active_file: Some(PathBuf::from("C:/proj/a.rs")),
        ..UiPrefs::default()
    };
    edited.file_scroll.insert("C:/proj/a.rs".into(), 42.5);
    let json = serde_json::to_string(&edited).unwrap();
    let back: UiPrefs = serde_json::from_str(&json).unwrap();
    assert!(back.high_contrast);
    assert_eq!(back.text_scale, 1.25);
    assert_eq!(back.file_scroll.get("C:/proj/a.rs"), Some(&42.5));
    assert_eq!(back.open_files, edited.open_files);
    assert_eq!(back.active_file, edited.active_file);
}

#[test]
fn context_window_resolution_and_auto_budget() {
    let mut config = Config::with_defaults();
    // Per-kind default (Anthropic 200k), global default fallback.
    assert_eq!(
        config.context_tokens("anthropic", "claude-sonnet-4-5"),
        200_000
    );
    assert_eq!(config.context_tokens("ghost", "m"), DEFAULT_CONTEXT_TOKENS);

    // Provider override, then a per-model override wins.
    config.provider_mut("anthropic").unwrap().context_tokens = Some(64_000);
    assert_eq!(config.context_tokens("anthropic", "x"), 64_000);
    config.model_context.insert("anthropic/x".into(), 32_000);
    assert_eq!(config.context_tokens("anthropic", "x"), 32_000);

    // Auto budget = context - (4096 + 5%); explicit caps are clamped.
    let auto = config.usable_input_tokens("anthropic", "x", 0);
    assert!(auto > 20_000 && auto < 32_000, "auto = {auto}");
    assert_eq!(config.usable_input_tokens("anthropic", "x", 100_000), auto);
    assert_eq!(config.usable_input_tokens("anthropic", "x", 8_000), 8_000);
}

#[test]
fn model_meta_resolves_context_and_capabilities() {
    assert_eq!(
        normalize_model("anthropic/claude-sonnet-4.5"),
        "claudesonnet45"
    );
    assert_eq!(estimated_context("claude-sonnet-4-5"), Some(200_000));
    assert_eq!(estimated_context("gemini-2.5-pro"), Some(1_000_000));

    let mut config = Config::default();
    // Cross-provider metadata contributes capabilities, not the window.
    config.model_meta.insert(
        "model/claudesonnet45".into(),
        ModelMeta {
            context_tokens: Some(300_000),
            input: vec!["text".into(), "image".into()],
            ..Default::default()
        },
    );
    assert_eq!(
        config.context_tokens("openrouter", "claude-sonnet-4-5"),
        200_000
    );
    // Exact provider/model metadata does supply the window.
    config.model_meta.insert(
        "openrouter/claude-sonnet-4-5".into(),
        ModelMeta {
            context_tokens: Some(300_000),
            ..Default::default()
        },
    );
    assert_eq!(
        config.context_tokens("openrouter", "claude-sonnet-4-5"),
        300_000
    );
    // An explicit per-model override still wins.
    config
        .model_context
        .insert("openrouter/claude-sonnet-4-5".into(), 100_000);
    assert_eq!(
        config.context_tokens("openrouter", "claude-sonnet-4-5"),
        100_000
    );
}

#[test]
fn model_price_prefers_catalogue_then_estimates() {
    // No data → a known family still gets a rough estimate.
    let config = Config::default();
    let (opus_in, opus_out) = estimated_price("claude-opus-4").unwrap();
    assert!((opus_in - 15e-6).abs() < 1e-12 && (opus_out - 75e-6).abs() < 1e-12);
    let (input, output) = config
        .model_price("anthropic", "claude-sonnet-4-5")
        .unwrap();
    assert!((input - 3e-6).abs() < 1e-12 && (output - 15e-6).abs() < 1e-12);
    assert_eq!(config.model_price("anthropic", "some-unknown-model"), None);

    // A catalogue entry (exact or normalized) overrides the estimate.
    let mut config = config;
    config.model_meta.insert(
        "openrouter/vendor/claude-sonnet-4.5".into(),
        ModelMeta {
            prompt_price: Some(1e-6),
            completion_price: Some(2e-6),
            ..Default::default()
        },
    );
    assert_eq!(
        config.model_price("openrouter", "vendor/claude-sonnet-4.5"),
        Some((1e-6, 2e-6))
    );
    // Normalized cross-provider match is used when there is no exact entry.
    config.model_meta.insert(
        "model/someunknownmodel".into(),
        ModelMeta {
            prompt_price: Some(4e-7),
            completion_price: Some(8e-7),
            ..Default::default()
        },
    );
    assert_eq!(
        config.model_price("anthropic", "some-unknown-model"),
        Some((4e-7, 8e-7))
    );
}

#[test]
fn sanitize_drops_scratch_and_demo_projects() {
    let mut config = Config::default();
    config.projects.push(crate::project::Project::new(
        "rushd-project-1-2",
        std::env::temp_dir().join("rushd-project-1-2"),
    ));
    // `RUSH_DEMO_FULL` names its temp workspace "Aurora" — the old name-only
    // check missed these and repeated runs filled Home with duplicate rows.
    config.projects.push(crate::project::Project::new(
        "Aurora",
        std::env::temp_dir().join("rush-demo-full-1234"),
    ));
    // A stale temp project whose folder is gone.
    config.projects.push(crate::project::Project::new(
        "Old scratch",
        std::env::temp_dir().join("definitely-gone-project"),
    ));
    // The demo's fake Home-rail roots.
    config
        .projects
        .push(crate::project::Project::new("Aurora", "C:/demo/Aurora"));
    config
        .projects
        .push(crate::project::Project::new("Tide", "C:/demo/Tide"));
    // A real project survives.
    config
        .projects
        .push(crate::project::Project::new("real", "C:/real"));
    assert!(config.sanitize_projects());
    assert_eq!(config.projects.len(), 1);
    assert_eq!(config.projects[0].name, "real");
    assert!(!config.sanitize_projects());
}

#[test]
fn remember_project_dedupes_path_variants() {
    let mut config = Config::default();
    let base = std::env::temp_dir().join("rush-dedupe-project");
    let first = config.remember_project(&base);
    let with_separator = std::path::PathBuf::from(format!("{}/", base.display()));
    let second = config.remember_project(&with_separator);
    assert_eq!(first, second);
    assert_eq!(config.projects.len(), 1);

    #[cfg(windows)]
    {
        let upper = base.to_string_lossy().to_uppercase();
        let third = config.remember_project(upper);
        let mixed = base.to_string_lossy().replace('\\', "/");
        let fourth = config.remember_project(mixed);
        assert_eq!(first, third);
        assert_eq!(first, fourth);
        assert_eq!(config.projects.len(), 1);
    }
}

#[test]
fn inline_api_key_account_resolves() {
    let account = AccountConfig::with_key("test", "sk-123");
    assert_eq!(account.api_key.as_deref(), Some("sk-123"));
    assert!(account.api_key_env.is_none());
    assert_eq!(account.resolve_api_key().as_deref(), Some("sk-123"));
}

#[test]
fn agent_setup_and_tool_permissions_round_trip() {
    let mut config = Config::default();
    config.ui.agent_setup_step = 2;
    config
        .tool_permissions
        .insert("write_file".into(), "deny".into());
    config.allowed_paths.push("write_file:src".into());
    let json = serde_json::to_string(&config).unwrap();
    let back: Config = serde_json::from_str(&json).unwrap();
    assert_eq!(back.ui.agent_setup_step, 2);
    assert_eq!(
        back.tool_permissions.get("write_file").map(String::as_str),
        Some("deny")
    );
    assert_eq!(back.allowed_paths, vec!["write_file:src".to_string()]);

    // Absent fields fall back to defaults so old configs still load.
    let empty: Config = serde_json::from_str("{}").unwrap();
    assert_eq!(empty.ui.agent_setup_step, 0);
    assert!(empty.tool_permissions.is_empty());
    assert!(empty.allowed_paths.is_empty());
}

#[test]
fn backfill_restores_provider_shells_and_skills_dir() {
    // A blank config (e.g. `Config::default()` persisted by an old build)
    // has no provider shells to connect to.
    let mut config = Config::default();
    assert!(config.providers.is_empty());
    assert!(config.backfill_defaults());
    assert!(config.providers.iter().any(|p| p.id == "anthropic"));
    assert!(config.providers.iter().any(|p| p.id == "openrouter"));
    assert!(!config.skills_dirs.is_empty());
    // Idempotent: a populated config is left alone.
    assert!(!config.backfill_defaults());
}

#[test]
fn project_settings_round_trip() {
    let dir = temp_dir("rt");
    std::fs::create_dir_all(&dir).unwrap();
    let settings = ProjectSettings {
        default_mode: Some("plan".into()),
        input_budget_tokens: Some(32_000),
        extra_roots: vec![PathBuf::from("C:/other")],
        ignore: vec!["vendor".into(), "*.log".into()],
    };
    settings.save(&dir).unwrap();
    assert!(dir.join(".rush").join("settings.json").exists());
    let loaded = ProjectSettings::load(&dir).unwrap();
    assert_eq!(loaded, settings);
    assert_eq!(
        loaded.ignore,
        vec!["vendor".to_string(), "*.log".to_string()]
    );
    assert_eq!(loaded.effective_input_budget(48_000), 32_000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_project_settings_is_none() {
    let dir = temp_dir("missing");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(ProjectSettings::load(&dir).is_none());
    assert_eq!(
        ProjectSettings::default().effective_input_budget(48_000),
        48_000
    );
    let _ = std::fs::remove_dir_all(&dir);
}
