//! Deterministic memory eval. Runs offline (no provider key): it seeds a vault in
//! a temp dir, then asserts the observable contract the agent relies on — the
//! injected prompt block, navigation, search and the write/forget lifecycle.
//!
//! Run: `cargo run -p ide-agent --example memory_eval`
//!
//! This is opt-in tooling, not a CI gate. The live-prompt variant is a separate,
//! manual check (free OpenRouter models rate-limit too aggressively for CI).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use ide_agent::memory::{
    app_vault_dir, preferences_path, project_vault_dir, prompt_block, search_vault, Preferences,
    RememberInput, Vault,
};

fn main() {
    let id = std::process::id();
    let n = AtomicU64::new(0).fetch_add(1, Ordering::SeqCst);
    let base = std::env::temp_dir().join(format!("rush-memory-eval-{id}-{n}"));
    let root = base.join("project");
    let config = base.join("config");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&config).unwrap();

    let mut checks: Vec<(&str, bool)> = Vec::new();

    let project = Vault::new(project_vault_dir(&root));
    let app = Vault::new(app_vault_dir(&config));
    let prefs = Preferences::new(preferences_path(&config));

    // Write a hub + a member, a preference and an app note.
    project
        .remember(
            RememberInput {
                title: "Build",
                description: "how the project builds",
                body: "prose",
                hubs: &[],
            },
            false,
        )
        .unwrap();
    let stale_hubs = vec!["build".to_string()];
    project
        .remember(
            RememberInput {
                title: "Stale rlibs",
                description: "clear release deps before packaging",
                body: "delete target/release/deps ide_core",
                hubs: &stale_hubs,
            },
            false,
        )
        .unwrap();
    prefs.add("Prefer unified diffs over prose").unwrap();
    app.remember(
        RememberInput {
            title: "Past project",
            description: "a previous codebase's conventions",
            body: "named projects as plain text",
            hubs: &[],
        },
        false,
    )
    .unwrap();

    let block = prompt_block(&root, &config);
    checks.push((
        "preferences are injected",
        block.contains("Prefer unified diffs"),
    ));
    checks.push((
        "hub index is injected",
        block.contains("[[build]]") && block.contains("how the project builds"),
    ));
    checks.push((
        "leaf detail is not injected",
        !block.contains("delete target/release/deps"),
    ));
    checks.push((
        "app vault is a pointer, not injected",
        !block.contains("named projects as plain text"),
    ));

    let note = project.get("build").expect("hub resolves by name");
    checks.push((
        "read_note returns members",
        project
            .members(&note.slug)
            .iter()
            .any(|m| m.slug == "stale-rlibs"),
    ));

    let hits = search_vault(&app, "previous codebase", 10);
    checks.push((
        "search finds the app note",
        hits.iter().any(|hit| hit.slug == "past-project"),
    ));

    let unreachable = project.unreachable();
    checks.push(("every note is reachable from a hub", unreachable.is_empty()));

    // Deleting a hub with members is refused, then cascade reparents.
    checks.push((
        "hub with members refuses deletion",
        project.forget("build", false).is_err(),
    ));
    checks.push((
        "cascade deletion succeeds",
        project.forget("build", true).is_ok(),
    ));

    let mut failed = 0;
    for (label, ok) in &checks {
        println!("{} {label}", if *ok { "PASS" } else { "FAIL" });
        if !ok {
            failed += 1;
        }
    }
    println!("\n{} checks, {} failed", checks.len(), failed);

    let _ = std::fs::remove_dir_all(&base);
    if failed > 0 {
        std::process::exit(1);
    }
    let _ = Path::new(".");
}
