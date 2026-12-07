//! Agent capabilities: symbol search/read, skill loading, and the sandbox that
//! keeps file tools inside the workspace.

use std::path::PathBuf;

use ide_agent::{PermissionMode, SkillRef, ToolContext, ToolRegistry};

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("rush-tools-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    root
}

fn ctx(root: PathBuf) -> ToolContext {
    let symbols = ide_agent::SymbolIndex::new(root.clone());
    ToolContext {
        root,
        mode: PermissionMode::Auto,
        symbols: Some(std::sync::Arc::new(std::sync::Mutex::new(symbols))),
        ..Default::default()
    }
}

#[tokio::test]
async fn search_symbols_then_read_symbol_round_trip() {
    let root = root("symbols");
    std::fs::write(
        root.join("src/lib.rs"),
        "pub struct Store { n: usize }\n\n\
         impl Store {\n    pub fn insert(&mut self, value: usize) -> usize {\n        \
         self.n += value;\n        self.n\n    }\n}\n\n\
         pub fn helper() -> usize { 1 }\n",
    )
    .unwrap();

    let registry = ToolRegistry::with_builtins();
    let ctx = ctx(root.clone());

    let found = registry
        .call(
            &ctx,
            "search_symbols",
            serde_json::json!({"query": "insert", "kind": "fn"}),
        )
        .await
        .expect("search runs");
    assert!(found.contains("Store::insert"), "{found}");
    let id = found.lines().next().unwrap().split('\t').next().unwrap();
    assert!(id.starts_with("src/lib.rs:"), "{id}");

    let code = registry
        .call(&ctx, "read_symbol", serde_json::json!({"id": id}))
        .await
        .expect("read runs");
    assert!(code.contains("self.n += value;"), "{code}");
    assert!(code.contains("Store::insert"), "{code}");

    // An agent write is visible to the next search without a manual refresh.
    registry
        .call(
            &ctx,
            "replace_in_file",
            serde_json::json!({
                "path": "src/lib.rs",
                "old": "pub fn helper() -> usize { 1 }",
                "new": "pub fn helper() -> usize { 2 }\n\npub fn added_later() {}",
            }),
        )
        .await
        .expect("write runs");
    let found = registry
        .call(
            &ctx,
            "search_symbols",
            serde_json::json!({"query": "added_later"}),
        )
        .await
        .expect("search runs");
    assert!(found.contains("added_later"), "{found}");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn read_skill_returns_the_instructions() {
    let registry = ToolRegistry::with_builtins();
    let mut context = ctx(root("skill"));
    context.skills = vec![SkillRef {
        name: "rust-review".into(),
        description: "Review Rust code".into(),
        instructions: "Check ownership and error handling.".into(),
    }];

    let loaded = registry
        .call(
            &context,
            "read_skill",
            serde_json::json!({"name": "rust-review"}),
        )
        .await
        .expect("skill loads");
    assert!(loaded.contains("Check ownership"), "{loaded}");

    let err = registry
        .call(&context, "read_skill", serde_json::json!({"name": "nope"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("rust-review"), "lists what exists: {err}");
}

#[tokio::test]
async fn read_tools_are_allowed_in_plan_mode() {
    let registry = ToolRegistry::with_builtins();
    let mut context = ctx(root("plan"));
    context.mode = PermissionMode::Plan;
    context.skills = vec![SkillRef {
        name: "s".into(),
        description: String::new(),
        instructions: "do it".into(),
    }];
    assert!(registry
        .call(
            &context,
            "search_symbols",
            serde_json::json!({"query": "x"})
        )
        .await
        .is_ok());
    assert!(registry
        .call(&context, "read_skill", serde_json::json!({"name": "s"}))
        .await
        .is_ok());
    // Mutating tools still don't run in Plan.
    assert!(registry
        .call(
            &context,
            "write_file",
            serde_json::json!({"path": "a.txt", "content": "x"})
        )
        .await
        .is_err());
}

#[tokio::test]
async fn writes_cannot_escape_the_workspace() {
    let root = root("escape");
    let registry = ToolRegistry::with_builtins();
    let context = ctx(root.clone());

    // `..` is rejected lexically.
    assert!(registry
        .call(
            &context,
            "write_file",
            serde_json::json!({"path": "../outside.txt", "content": "x"})
        )
        .await
        .is_err());

    // A symlink/junction inside the workspace that points outside is rejected
    // after canonicalisation (Windows junctions need no admin rights).
    let outside = std::env::temp_dir().join(format!("rush-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    let link = root.join("link");
    if std::os::windows::fs::symlink_dir(&outside, &link).is_ok()
        || create_junction(&outside, &link).is_ok()
    {
        let result = registry
            .call(
                &context,
                "read_file",
                serde_json::json!({"path": "link/secret.txt"}),
            )
            .await;
        assert!(result.is_err(), "symlinked read must be refused");
    }

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}

#[cfg(windows)]
fn create_junction(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mklink failed"))
    }
}
