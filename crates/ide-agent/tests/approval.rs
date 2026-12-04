//! Verifies that the approval gate can block a mutating tool.

use std::sync::Arc;

use ide_agent::{approval_channel, ApprovalGate, ApprovalPrompt, ToolContext, ToolRegistry};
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
