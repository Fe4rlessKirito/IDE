//! Verifies that the approval gate can block a mutating tool.

use std::sync::Arc;

use ide_agent::{
    approval_channel, ApprovalGate, ApprovalPrompt, PermissionMode, ToolContext, ToolRegistry,
};
use serde_json::json;

struct FixedGate {
    approve: bool,
}

impl ApprovalGate for FixedGate {
    fn approve(&self, _prompt: ApprovalPrompt) -> bool {
        self.approve
    }
}

fn root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("rush-approval-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[tokio::test]
async fn denied_write_does_not_touch_disk() {
    let root = root("denied");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: Some(Arc::new(FixedGate { approve: false })),
        ledger: None,
        mode: PermissionMode::Ask,
        ..Default::default()
    };

    let registry = ToolRegistry::with_builtins();
    let result = registry
        .call(
            &ctx,
            "write_file",
            json!({ "path": "blocked.txt", "content": "nope" }),
        )
        .await;

    assert!(result.is_err(), "denied tool should fail");
    assert!(
        !root.join("blocked.txt").exists(),
        "file must not be written"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn approved_write_goes_through() {
    let root = root("approved");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: Some(Arc::new(FixedGate { approve: true })),
        ledger: None,
        mode: PermissionMode::Ask,
        ..Default::default()
    };

    let registry = ToolRegistry::with_builtins();
    registry
        .call(
            &ctx,
            "write_file",
            json!({ "path": "allowed.txt", "content": "yes" }),
        )
        .await
        .expect("approved tool runs");

    assert_eq!(
        std::fs::read_to_string(root.join("allowed.txt")).unwrap(),
        "yes"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn channel_gate_relays_the_decision() {
    let root = root("channel");
    let (gate, receiver) = approval_channel();

    let responder = std::thread::spawn(move || {
        let request = receiver.recv().expect("approval request");
        assert_eq!(request.tool, "write_file");
        assert_eq!(request.path.as_deref(), Some("via-channel.txt"));
        request.responder.send(true).unwrap();
    });

    let ctx = ToolContext {
        root: root.clone(),
        approvals: Some(gate),
        ledger: None,
        mode: PermissionMode::Ask,
        ..Default::default()
    };

    ToolRegistry::with_builtins()
        .call(
            &ctx,
            "write_file",
            json!({ "path": "via-channel.txt", "content": "ok" }),
        )
        .await
        .expect("approved via channel");

    responder.join().unwrap();
    assert!(root.join("via-channel.txt").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn plan_mode_denies_mutating_tools() {
    let root = root("plan-deny");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: None,
        ledger: None,
        mode: PermissionMode::Plan,
        ..Default::default()
    };

    let result = ToolRegistry::with_builtins()
        .call(
            &ctx,
            "write_file",
            json!({ "path": "blocked.txt", "content": "x" }),
        )
        .await;

    assert!(result.is_err(), "plan mode must deny writes");
    assert!(!root.join("blocked.txt").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn plan_mode_allows_read_only_tools() {
    let root = root("plan-read");
    std::fs::write(root.join("note.txt"), "hello").unwrap();
    let ctx = ToolContext {
        root: root.clone(),
        approvals: None,
        ledger: None,
        mode: PermissionMode::Plan,
        ..Default::default()
    };

    let text = ToolRegistry::with_builtins()
        .call(&ctx, "read_file", json!({ "path": "note.txt" }))
        .await
        .expect("read is allowed in plan mode");
    assert!(text.contains("hello"));

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn unknown_tools_are_denied_in_plan_mode() {
    // An MCP tool is registered without an explicit permission; it must not slip
    // past Plan mode just because nobody classified it.
    let root = root("plan-mcp");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: None,
        ledger: None,
        mode: PermissionMode::Plan,
        ..Default::default()
    };

    let result = ToolRegistry::with_builtins()
        .call(&ctx, "some_server__mutate", json!({}))
        .await;

    assert!(
        result.is_err(),
        "an unclassified (MCP) tool must not run in plan mode"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn auto_mode_applies_without_an_approval_gate() {
    let root = root("auto");
    let ctx = ToolContext {
        root: root.clone(),
        approvals: None,
        ledger: None,
        mode: PermissionMode::Auto,
        ..Default::default()
    };

    ToolRegistry::with_builtins()
        .call(
            &ctx,
            "write_file",
            json!({ "path": "auto.txt", "content": "ok" }),
        )
        .await
        .expect("auto mode writes without prompting");

    assert!(root.join("auto.txt").exists());

    let _ = std::fs::remove_dir_all(&root);
}
