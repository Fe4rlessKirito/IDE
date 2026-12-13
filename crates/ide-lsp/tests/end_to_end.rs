//! End-to-end test: spawn the fake language server as a real child process and
//! drive it through the public `LspClient` API.

use std::time::Duration;

use ide_lsp::{LspClient, LspEvent, Position, Severity};

#[tokio::test]
async fn talks_to_a_real_server_process() {
    let exe = env!("CARGO_BIN_EXE_fake-lsp");
    let mut client = LspClient::spawn(exe, &[], "file:///fake")
        .await
        .expect("spawn fake server");

    // didOpen triggers a publishDiagnostics notification.
    client
        .did_open("file:///fake/a.rs", "rust", 1, "fn main() {}")
        .await
        .unwrap();

    let mut diagnostics = None;
    for _ in 0..300 {
        if let Some(LspEvent::Diagnostics {
            uri,
            diagnostics: items,
        }) = client.try_recv()
        {
            diagnostics = Some((uri, items));
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (uri, items) = diagnostics.expect("diagnostics arrived");
    assert_eq!(uri, "file:///fake/a.rs");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].severity(), Severity::Error);
    assert_eq!(items[0].message, "fake error");

    // The server advertises incremental sync and accepts a range change.
    assert_eq!(client.sync_kind(), ide_lsp::SyncKind::Incremental);
    client
        .did_change_incremental(
            "file:///fake/a.rs",
            2,
            ide_lsp::Range {
                start: Position {
                    line: 0,
                    character: 3,
                },
                end: Position {
                    line: 0,
                    character: 3,
                },
            },
            "x",
        )
        .await
        .unwrap();

    // Request/response round trips.
    let hover = client
        .hover(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(hover.as_deref(), Some("fake hover"));

    let definitions = client
        .definition(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].uri, "file:///fake/target.rs");
    assert_eq!(definitions[0].range.start.line, 3);

    let completions = client
        .completion(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert!(completions.iter().any(|item| item.label == "println!"));
    let println_item = completions
        .iter()
        .find(|item| item.label == "println!")
        .unwrap();
    assert_eq!(println_item.detail.as_deref(), Some("macro"));
    assert_eq!(
        println_item.documentation.as_deref(),
        Some("Print to stdout.")
    );

    // `panic!` defers its documentation to `completionItem/resolve`.
    let panic_item = completions
        .iter()
        .find(|item| item.label == "panic!")
        .unwrap();
    assert!(panic_item.documentation.is_none());
    assert!(panic_item.data.is_some(), "data carries the resolve token");
    let resolved = client.resolve_completion(panic_item).await.unwrap();
    assert_eq!(resolved.label, "panic!");
    assert_eq!(
        resolved.documentation.as_deref(),
        Some("Resolved documentation.")
    );

    let signatures = client
        .signature_help(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(signatures, vec!["fn f(a: i32) -> i32"]);

    let symbols = client.document_symbols("file:///fake/a.rs").await.unwrap();
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "main");

    let edits = client.formatting("file:///fake/a.rs", 4).await.unwrap();
    assert_eq!(
        ide_lsp::apply_text_edits("body text", &edits),
        "formatted text"
    );

    let rename = client
        .rename(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 4,
            },
            "renamed",
        )
        .await
        .unwrap();
    assert_eq!(rename.len(), 1);
    assert_eq!(
        ide_lsp::apply_text_edits("fn main() {}", &rename[0].edits),
        "fn renamed() {}"
    );

    // References, type/implementation definitions.
    let references = client
        .references(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 4,
            },
            true,
        )
        .await
        .unwrap();
    assert_eq!(references.len(), 2);
    assert_eq!(references[1].uri, "file:///fake/b.rs");

    let type_def = client
        .type_definition(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(type_def[0].uri, "file:///fake/types.rs");

    let implementations = client
        .implementation(
            "file:///fake/a.rs",
            Position {
                line: 0,
                character: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(implementations[0].uri, "file:///fake/impl.rs");

    // Workspace symbols carry their file uri.
    let workspace = client.workspace_symbols("Fake").await.unwrap();
    assert_eq!(workspace.len(), 1);
    assert_eq!(workspace[0].name, "FakeSymbol");
    assert_eq!(workspace[0].uri.as_deref(), Some("file:///fake/lib.rs"));
    assert_eq!(workspace[0].line, 9);

    // Code actions carry their workspace edits.
    let actions = client
        .code_actions(
            "file:///fake/a.rs",
            ide_lsp::Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end: Position {
                    line: 0,
                    character: 0,
                },
            },
            &[],
        )
        .await
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].title, "Fix it");
    assert_eq!(
        ide_lsp::apply_text_edits("fn main() {}", &actions[0].files[0].edits),
        "fixed main() {}"
    );

    client.shutdown().await;
}
