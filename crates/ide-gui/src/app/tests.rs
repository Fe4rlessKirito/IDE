//! Headless UI/unit tests for the split app modules.

use super::composer::{apply_mention, compose_user_message, context_body, mention_at};
use super::integrations::parse_openrouter_models;
use super::settings::settings_search;
use super::setup::*;
use super::*;

#[test]
fn reorder_tabs_moves_items_and_follows_the_active_index() {
    let mut items = vec!["a", "b", "c", "d"];
    let mut active = Some(2); // c
    reorder_tabs(&mut items, 2, 0, &mut active);
    assert_eq!(items, vec!["c", "a", "b", "d"]);
    assert_eq!(active, Some(0), "active item moved with the tab");

    let mut active = Some(1); // a
    reorder_tabs(&mut items, 3, 1, &mut active);
    assert_eq!(items, vec!["c", "d", "a", "b"]);
    assert_eq!(active, Some(2), "a shifted right by the inserted tab");

    let mut active = Some(0); // c
    reorder_tabs(&mut items, 0, 3, &mut active);
    assert_eq!(items, vec!["d", "a", "b", "c"]);
    assert_eq!(active, Some(3));

    // No-op / out-of-bounds.
    let mut active = Some(1);
    reorder_tabs(&mut items, 9, 0, &mut active);
    reorder_tabs(&mut items, 1, 1, &mut active);
    assert_eq!(items, vec!["d", "a", "b", "c"]);
    assert_eq!(active, Some(1));
}

#[test]
fn text_file_filter_skips_binaries() {
    assert!(is_text_file(Path::new("src/main.rs")));
    assert!(is_text_file(Path::new("Cargo.lock")));
    assert!(!is_text_file(Path::new("logo.png")));
    assert!(!is_text_file(Path::new("rush.exe")));
}

#[test]
fn code_files_open_in_the_editor_and_text_files_preview() {
    assert!(is_code_path(Path::new("src/main.rs")));
    assert!(is_code_path(Path::new("web/app.tsx")));
    assert!(is_code_path(Path::new("scripts/build.ps1")));
    assert!(!is_code_path(Path::new("README.md")));
    assert!(!is_code_path(Path::new("notes.txt")));
    assert!(!is_code_path(Path::new("package.json")));
    assert!(!is_code_path(Path::new("Cargo.toml")));
}

#[test]
fn edit_tool_diff_carries_old_and_new_text() {
    let input = serde_json::json!({ "old": "a\nb\n", "new": "a\nc\n" });
    let (before, after) = tool_edit_change("replace_in_file", &input).expect("replace diff");
    assert_eq!(before.as_deref(), Some("a\nb\n"));
    assert_eq!(after, "a\nc\n");
    let input = serde_json::json!({ "content": "new file\n" });
    let (before, after) = tool_edit_change("write_file", &input).expect("write diff");
    assert!(before.is_none());
    assert_eq!(after, "new file\n");
    assert!(tool_edit_change("read_file", &input).is_none());
}

#[test]
fn pretty_keys_formats_binding_specs() {
    assert_eq!(pretty_keys("ctrl+shift+s"), "Ctrl+Shift+S");
    assert_eq!(pretty_keys("ctrl+alt+down"), "Ctrl+Alt+↓");
    assert_eq!(pretty_keys("esc"), "Esc");
    assert_eq!(pretty_keys("ctrl+enter"), "Ctrl+Enter");
    assert_eq!(pretty_keys("f12"), "F12");
    assert_eq!(pretty_keys("ctrl+."), "Ctrl+.");
    assert_eq!(pretty_keys("  ctrl + `  "), "Ctrl+`");
    // Unknown multi-char names are title-cased, not dropped.
    assert_eq!(pretty_keys("ctrl+page_up"), "Ctrl+Page_up");
}

#[test]
fn demo_memory_writes_a_navigable_project_and_app_vault() {
    let base = std::env::temp_dir().join(format!("rush-demo-mem-test-{}", std::process::id()));
    let project = base.join("project");
    let app = base.join("app");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&app).unwrap();

    write_demo_memory(&project, &app);

    let project_vault = ide_agent::memory::Vault::new(&project);
    let app_vault = ide_agent::memory::Vault::new(&app);
    assert!(project_vault.get("build").is_some());
    assert!(project_vault.get("stale-rlibs").is_some());
    assert!(project_vault.get("large-file-mode").is_some());
    assert!(app_vault.get("past-project").is_some());
    // App notes never leak into the project vault.
    assert!(project_vault.get("past-project").is_none());

    // The hub TOC and index were generated.
    let build = project_vault.get("build").unwrap();
    assert!(
        build.body.contains("[[stale-rlibs]]"),
        "hub lists its member: {}",
        build.body
    );
    assert!(!project_vault.index_block().is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn demo_full_project_has_a_real_tree_and_vault() {
    let root = std::env::temp_dir().join(format!("rush-demo-full-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    write_demo_project(&root);
    write_demo_memory(
        &ide_agent::memory::project_vault_dir(&root),
        &ide_agent::memory::app_vault_dir(&root.join("app")),
    );

    // The files the editor/explorer will show actually exist.
    for rel in ["Cargo.toml", "README.md", "src/agent.rs", "src/tools.rs"] {
        assert!(root.join(rel).is_file(), "missing {rel}");
    }
    let agent = std::fs::read_to_string(root.join("src/agent.rs")).unwrap();
    assert!(agent.contains("pub struct Plan"), "{agent}");

    // The project memory vault is navigable from its index.
    let vault = ide_agent::memory::Vault::new(ide_agent::memory::project_vault_dir(&root));
    assert!(vault.get("build").is_some());
    assert!(!vault.index_block().is_empty());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn context_breakdown_and_budget_percent() {
    let estimate = ide_agent::RequestEstimate {
        system: 1_000,
        conversation: 3_000,
        tools: 6_000,
    };
    let rows = context_breakdown(&estimate);
    assert_eq!(
        rows,
        [
            ("System prompt", 1_000),
            ("Conversation", 3_000),
            ("Tool schemas", 6_000),
        ]
    );
    assert_eq!(estimate.total(), 10_000);

    // Percentages are whole numbers, clamped, and 0 when unset.
    assert_eq!(budget_percent(5_000, 10_000), 50);
    assert_eq!(budget_percent(10_000, 10_000), 100);
    assert_eq!(budget_percent(20_000, 10_000), 100);
    assert_eq!(budget_percent(1_000, 0), 0);
}

#[test]
fn context_panel_paints_the_breakdown() {
    let estimate = Some(ide_agent::RequestEstimate {
        system: 1_000,
        conversation: 3_000,
        tools: 6_000,
    });
    let (texts, shapes) = render_once("ctx-test", |ui| context_body(ui, estimate, 12_000));
    assert!(shapes > 0);
    let all = texts.join("\n");
    assert!(all.contains("System prompt"), "{all}");
    assert!(all.contains("Conversation"), "{all}");
    assert!(all.contains("Tool schemas"), "{all}");
    assert!(all.contains("effective input"), "{all}");
}

#[test]
fn context_panel_shows_an_empty_state_before_a_request() {
    let (texts, _) = render_once("ctx-empty", |ui| context_body(ui, None, 48_000));
    let all = texts.join("\n");
    assert!(all.contains("No request yet"), "{all}");
}

#[test]
fn keybinding_conflicts_are_detected() {
    let distinct = [("save", "ctrl+s"), ("close", "Ctrl+W")];
    assert!(keybinding_conflicts(&distinct).is_empty());

    // The same shortcut on two actions is reported once.
    let clash = [
        ("save", "ctrl+s"),
        ("palette", "shift+ctrl+p"),
        ("close", "Ctrl+S"),
    ];
    let conflicts = keybinding_conflicts(&clash);
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert!(conflicts[0].contains("save"), "{conflicts:?}");
    assert!(conflicts[0].contains("close"), "{conflicts:?}");
    assert!(!conflicts[0].contains("palette"), "{conflicts:?}");

    // Modifier order is normalised, so these two collide.
    let ordered = [("a", "shift+ctrl+p"), ("b", "ctrl+shift+p")];
    assert_eq!(keybinding_conflicts(&ordered).len(), 1);

    // Blank specs are ignored.
    assert!(keybinding_conflicts(&[("save", ""), ("close", "  ")]).is_empty());
}

#[test]
fn session_markdown_renders_messages() {
    let mut session = ide_core::Session::new(ProjectId::new(), "Test session");
    session.messages = vec![Message::user("hello"), Message::assistant("hi there")];
    let markdown = session_markdown(&session);
    assert!(markdown.starts_with("# Test session"), "{markdown}");
    assert!(markdown.contains("## User"));
    assert!(markdown.contains("## Assistant"));
    assert!(markdown.contains("hi there"));
}

#[test]
fn version_comparison_detects_newer_releases() {
    assert_eq!(parse_version("v1.2.3"), vec![1, 2, 3]);
    assert_eq!(parse_version("1.0.0"), vec![1, 0, 0]);
    assert!(is_newer_version("v1.2.0", "1.1.9"));
    assert!(is_newer_version("v2.0.0", "1.9.9"));
    assert!(!is_newer_version("v1.0.0", "1.0.0"));
    assert!(!is_newer_version("v0.9.0", "1.0.0"));
}

#[test]
fn settings_search_matches_labels_and_keywords() {
    let hits = settings_search("theme");
    assert!(hits
        .iter()
        .any(|(_, section)| *section == SettingsSection::Appearance));
    let hits = settings_search("keybind");
    assert!(hits.iter().any(|(label, _)| label.contains("Keybindings")));
    let hits = settings_search("api key");
    assert!(hits
        .iter()
        .any(|(_, section)| *section == SettingsSection::Extensions));
    assert!(settings_search("zzzz-none").is_empty());
    assert!(settings_search("   ").is_empty());
}

#[test]
fn path_prefix_takes_the_parent_directory() {
    assert_eq!(path_prefix("src/main.rs"), "src");
    assert_eq!(path_prefix("src/a/b.rs"), "src/a");
    // A root-level file is its own prefix (covers that one file).
    assert_eq!(path_prefix("main.rs"), "main.rs");
    // Backslashes normalise to forward slashes.
    assert_eq!(path_prefix("src\\lib.rs"), "src");
}

#[test]
fn parse_imported_config_accepts_json_and_rejects_garbage() {
    let config = parse_imported_config(r#"{ "providers": [] }"#).unwrap();
    assert!(config.providers.is_empty());
    assert!(parse_imported_config("not json").is_err());
}

#[test]
fn sanitize_filename_strips_bad_chars() {
    assert_eq!(sanitize_filename("Hello / World: v2"), "Hello - World- v2");
    assert_eq!(sanitize_filename("..."), "session");
    assert_eq!(sanitize_filename(""), "session");
}

#[test]
fn parses_key_specs() {
    assert!(matches!(
        parse_key_spec("ctrl+shift+p"),
        Some((egui::Key::P, true, true, false))
    ));
    assert!(matches!(
        parse_key_spec("ctrl+`"),
        Some((egui::Key::Backtick, true, false, false))
    ));
    assert!(matches!(
        parse_key_spec("f12"),
        Some((egui::Key::F12, false, false, false))
    ));
    assert!(parse_key_spec("ctrl+nope").is_none());
    assert_eq!(default_binding("save"), "ctrl+s");
    assert_eq!(default_binding("terminal"), "ctrl+`");
}

#[test]
fn find_files_matches_names_and_skips_ignored_dirs() {
    let root = std::env::temp_dir().join(format!(
        "rush-find-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(root.join("src/main.rs"), "").unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();
    std::fs::write(root.join("target/main.rs"), "").unwrap();

    let hits = find_files(&root, "main", 10, &[]);
    assert_eq!(hits.len(), 1, "target/ is ignored");
    assert!(hits[0].to_string_lossy().ends_with("main.rs"));

    let hits = find_files(&root, ".rs", 10, &[]);
    assert_eq!(hits.len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn is_ignored_matches_builtin_extras_and_suffixes() {
    // Built-in list (case-insensitive).
    assert!(is_ignored("target", &[]));
    assert!(is_ignored("Target", &[]));
    // Exact extra rule.
    assert!(is_ignored("vendor", &["vendor".into()]));
    assert!(!is_ignored("src", &["vendor".into()]));
    // `*`-prefix rule is a suffix match.
    assert!(is_ignored("debug.log", &["*.log".into()]));
    assert!(is_ignored("swap~", &["*~".into()]));
    assert!(!is_ignored("main.rs", &["*.log".into()]));
    // Blank rules are inert.
    assert!(!is_ignored("src", &["  ".into()]));
}

#[test]
fn find_files_honors_extra_ignore() {
    let root = std::env::temp_dir().join(format!(
        "rush-ignore-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("vendor")).unwrap();
    std::fs::write(root.join("src/app.rs"), "").unwrap();
    std::fs::write(root.join("vendor/app.rs"), "").unwrap();
    std::fs::write(root.join("notes.log"), "").unwrap();

    let hits = find_files(&root, ".rs", 10, &["vendor".into()]);
    assert_eq!(hits.len(), 1, "vendor/ is project-ignored");
    assert!(hits[0].to_string_lossy().contains("src"));

    let hits = find_files(&root, ".", 10, &["*.log".into()]);
    assert!(
        hits.iter()
            .all(|path| !path.to_string_lossy().ends_with(".log")),
        "*.log rule hides the log file"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sort_recent_orders_by_last_opened() {
    use ide_core::project::Project;
    let mut a = Project::new("a", "C:/a");
    let mut b = Project::new("b", "C:/b");
    let mut c = Project::new("c", "C:/c");
    a.last_opened_ms = 100;
    b.last_opened_ms = 300;
    c.last_opened_ms = 200;
    let mut list = vec![a, b, c];
    sort_recent(&mut list);
    let names: Vec<&str> = list.iter().map(|project| project.name.as_str()).collect();
    assert_eq!(names, vec!["b", "c", "a"]);
}

#[test]
fn message_text_content_joins_text_blocks() {
    let message = Message::user("hello world");
    assert!(message.text_content().contains("hello world"));
}

#[test]
fn transcript_fits_a_narrow_column() {
    let chat = demo_transcript();
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let mut rect = egui::Rect::NOTHING;
    for _ in 0..4 {
        let _ = ctx.run(input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rect = ui
                    .allocate_ui_with_layout(
                        egui::vec2(360.0, 700.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let mut images = std::collections::HashMap::new();
                            let mut open = None;
                            render_chat(ui, &chat, &mut images, &mut open);
                            ui.min_rect()
                        },
                    )
                    .inner;
            });
        });
    }
    assert!(
        rect.width() <= 360.5,
        "transcript overflowed its column: {rect:?}"
    );
    assert!(
        rect.left() >= 7.5,
        "transcript shifted off the left edge: {rect:?}"
    );
}

#[test]
fn transcript_shows_one_footer_per_turn() {
    // Intermediate tool-loop steps must not carry the model/tok-per-second
    // footer; only the turn's final assistant message does.
    let chat = demo_transcript();
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let mut output = ctx.run(input.clone(), |_| {});
    for _ in 0..3 {
        output = ctx.run(input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(600.0, 800.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let mut images = std::collections::HashMap::new();
                        let mut open = None;
                        render_chat(ui, &chat, &mut images, &mut open);
                    },
                );
            });
        });
    }
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        painted_text(&clipped.shape, &mut texts);
    }
    let footers: Vec<&String> = texts.iter().filter(|text| text.contains("tok/s")).collect();
    assert_eq!(
        footers.len(),
        1,
        "expected a single turn footer, got {footers:?}"
    );
    assert!(footers[0].contains("claude-sonnet-4-5"), "{:?}", footers[0]);
}

#[test]
fn mention_at_finds_the_token_under_the_caret() {
    // "@th" typed at the end of a sentence.
    let mention = mention_at("look at @th", 11).expect("a mention");
    assert_eq!((mention.start, mention.end), (8, 11));
    assert_eq!(mention.query, "th");
    // A bare "@" is a mention with an empty query.
    assert_eq!(mention_at("@", 1).unwrap().query, "");
    // A path with slashes stays a single token.
    assert_eq!(mention_at("x @src/a.rs", 11).unwrap().query, "src/a.rs");
    // Not triggered right after a word character.
    assert!(mention_at("mail@x", 6).is_none());
    // Whitespace ends the token before the caret.
    assert!(mention_at("@a b", 4).is_none());
}

#[test]
fn apply_mention_replaces_the_token_and_moves_the_caret() {
    let mention = mention_at("look at @th", 11).unwrap();
    let (text, caret) = apply_mention("look at @th", &mention, "@src/theme.rs");
    assert_eq!(text, "look at @src/theme.rs ");
    assert_eq!(caret, text.chars().count());
}

#[test]
fn diff_change_round_trips_through_apply_text_edits() {
    // The outgoing range (`diff_change`) and the incoming applier
    // (`apply_text_edits`) must agree, including on CRLF and astral chars.
    let pairs = [
        ("", "abc"),
        ("abc", ""),
        ("hello", "hello world"),
        ("a\nb\nc\n", "a\nX\nc\n"),
        ("line1\r\nline2", "line1\r\nchanged"),
        ("café ☕", "cafe"),
        ("a🌍b", "a🌍B"),
        ("🌍🌍", "🌍"),
        ("no change", "no change"),
    ];
    for (old, new) in pairs {
        let Some(change) = diff_change(old, new) else {
            assert_eq!(old, new, "diff_change returned None for a real change");
            continue;
        };
        let edit = ide_lsp::TextEdit {
            range: change.range,
            new_text: change.text.clone(),
        };
        let applied = ide_lsp::apply_text_edits(old, &[edit]);
        assert_eq!(applied, new, "round trip failed for {old:?} -> {new:?}");
    }
}

#[test]
fn tool_file_stats_counts_successful_edits_only() {
    let input = serde_json::json!({ "path": "a.rs", "old": "x", "new": "y\nz" });
    // A tool with no result yet (still running) claims nothing.
    assert_eq!(tool_file_stats("replace_in_file", &input, None), None);
    // A failed edit claims nothing either.
    let err = ("substring not found".to_string(), true);
    assert_eq!(tool_file_stats("replace_in_file", &input, Some(&err)), None);
    // One match: two lines added, one removed.
    let ok = ("replaced 1 occurrence(s) in a.rs".to_string(), false);
    assert_eq!(
        tool_file_stats("replace_in_file", &input, Some(&ok)),
        Some((2, 1))
    );
    // `all` over three matches multiplies the replaced block.
    let many = ("replaced 3 occurrence(s) in a.rs".to_string(), false);
    assert_eq!(
        tool_file_stats("replace_in_file", &input, Some(&many)),
        Some((6, 3))
    );
    // A write adds its lines and removes none.
    let write = serde_json::json!({ "path": "b.rs", "content": "a\nb\nc" });
    let ok = ("wrote 5 bytes to b.rs".to_string(), false);
    assert_eq!(
        tool_file_stats("write_file", &write, Some(&ok)),
        Some((3, 0))
    );
    // Reads carry no line stats.
    let read = serde_json::json!({ "path": "a.rs" });
    let ok = ("contents".to_string(), false);
    assert_eq!(tool_file_stats("read_file", &read, Some(&ok)), None);
}

#[test]
fn reference_label_uses_file_name_and_line() {
    let location = ide_lsp::Location {
        uri: "file:///C:/proj/src/main.rs".into(),
        range: ide_lsp::Range {
            start: ide_lsp::Position {
                line: 4,
                character: 2,
            },
            end: ide_lsp::Position {
                line: 4,
                character: 5,
            },
        },
    };
    let label = reference_label(&location);
    assert!(label.contains("main.rs"), "{label}");
    assert!(label.contains("5:3"), "{label}");
}

#[test]
fn compose_user_message_wraps_attachments() {
    let attachment = Attachment {
        label: "a.rs".into(),
        text: "fn a() {}".into(),
        image: None,
        path: None,
    };
    let out = compose_user_message("explain this", std::slice::from_ref(&attachment));
    assert!(out.contains("explain this"));
    assert!(out.contains("<attachment name=\"a.rs\">"));
    assert!(out.contains("fn a() {}"));
    // An attachment-only message still carries content.
    let only = compose_user_message("", std::slice::from_ref(&attachment));
    assert!(only.starts_with("<attachment"));
    // No attachments returns the text unchanged.
    assert_eq!(compose_user_message("hi", &[]), "hi");
}

#[test]
fn image_attachments_are_not_folded_into_text() {
    let image = Attachment {
        label: "pasted".into(),
        text: String::new(),
        image: Some(ImageAttachment {
            label: "pasted".into(),
            media_type: "image/png".into(),
            data: "AAAA".into(),
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
            texture: None,
        }),
        path: None,
    };
    assert_eq!(
        compose_user_message("look", std::slice::from_ref(&image)),
        "look"
    );
    assert_eq!(compose_user_message("", &[image]), "");
}

#[test]
fn png_round_trip_encodes_and_decodes() {
    let rgba = vec![255u8, 0, 0, 255, 0, 255, 0, 255];
    let data = encode_png_base64(2, 1, &rgba).expect("encode");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("base64");
    let (width, height, decoded) = decode_image_rgba(&bytes).expect("decode");
    assert_eq!((width, height), (2, 1));
    assert_eq!(decoded, rgba);
}

#[test]
fn find_matches_is_case_insensitive_and_non_overlapping() {
    let text = "let Foo = foo(); // FOO";
    let matches = find_matches(text, "foo", false);
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[0], (4, 7)); // Foo
    assert_eq!(matches[1], (10, 13)); // foo
    assert_eq!(matches[2], (20, 23)); // FOO
    assert!(find_matches(text, "foo", true).len() == 1);
    assert!(find_matches(text, "", false).is_empty());
}

#[test]
fn find_matches_uses_char_indices_for_unicode() {
    // `é` is one char but two bytes; ranges must stay in char space.
    let text = "é é";
    let matches = find_matches(text, "é", false);
    assert_eq!(matches, vec![(0, 1), (2, 3)]);
}

#[test]
fn textbuffer_replace_handles_unicode() {
    let mut text = ide_editor::TextBuffer::from_str("aébc");
    text.replace(1, 2, "X"); // replace the é
    assert_eq!(text.text(), "aXbc");
    text.replace(0, 3, "hi");
    assert_eq!(text.text(), "hic");
}

#[test]
fn diff_change_is_a_single_range() {
    let change = diff_change("hello world", "hello brave world").unwrap();
    assert_eq!(
        change.range.start,
        ide_lsp::Position {
            line: 0,
            character: 6
        }
    );
    assert_eq!(
        change.range.end,
        ide_lsp::Position {
            line: 0,
            character: 6
        }
    );
    assert_eq!(change.text, "brave ");

    let change = diff_change("a\nb\nc", "a\nB\nc").unwrap();
    assert_eq!(
        change.range.start,
        ide_lsp::Position {
            line: 1,
            character: 0
        }
    );
    assert_eq!(
        change.range.end,
        ide_lsp::Position {
            line: 1,
            character: 1
        }
    );
    assert_eq!(change.text, "B");

    assert!(diff_change("same", "same").is_none());
}

#[test]
fn position_in_counts_utf16_units() {
    let text = "aé\n😀b";
    assert_eq!(
        position_in(text, 0),
        ide_lsp::Position {
            line: 0,
            character: 0
        }
    );
    assert_eq!(
        position_in(text, 2),
        ide_lsp::Position {
            line: 0,
            character: 2
        }
    );
    assert_eq!(
        position_in(text, 3),
        ide_lsp::Position {
            line: 1,
            character: 0
        }
    );
    assert_eq!(
        position_in(text, 4),
        ide_lsp::Position {
            line: 1,
            character: 2
        }
    );
}

#[test]
fn collect_hits_finds_lines_and_skips_ignored_dirs() {
    let root = std::env::temp_dir().join(format!("rush-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(root.join("src/a.rs"), "alpha\nBeta\nbeta\n").unwrap();
    std::fs::write(root.join("target/skip.rs"), "beta\n").unwrap();

    let hits = collect_hits(&root, "beta", false, 100, &[]);
    assert_eq!(hits.len(), 2, "case-insensitive match in src only");
    assert_eq!(hits[0].line, 2);
    assert!(hits
        .iter()
        .all(|hit| !hit.path.to_string_lossy().contains("target")));

    let exact = collect_hits(&root, "Beta", true, 100, &[]);
    assert_eq!(exact.len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}

/// Recursively collect every text run painted in a frame (via `Shape::Text`
/// galleys). This is the backbone of the headless UI snapshot tests.
fn painted_text(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
        egui::epaint::Shape::Vec(shapes) => {
            for shape in shapes {
                painted_text(shape, out);
            }
        }
        _ => {}
    }
}

fn render_once(id: &str, mut add: impl FnMut(&mut egui::Ui)) -> (Vec<String>, usize) {
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    let mut shape_count = 0;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    // A few passes: egui initialises areas on the first pass and paints
    // their content on later ones, so snapshot the last frame.
    let mut output = ctx.run(input.clone(), |_ctx| {});
    for _ in 0..3 {
        output = ctx.run(input.clone(), |ctx| {
            modal_at(ctx, id, "Snapshot", 400.0, 0.0, &mut add);
        });
    }
    for clipped in &output.shapes {
        shape_count += 1;
        painted_text(&clipped.shape, &mut texts);
    }
    (texts, shape_count)
}

#[test]
fn modal_ignores_backdrop_clicks_and_closes_on_escape() {
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
    let mut input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let close = std::cell::Cell::new(false);
    let draw = |ctx: &egui::Context| {
        let result = modal_at(ctx, "backdrop-test", "Dialog", 400.0, 0.0, |ui| {
            ui.label("body");
        });
        if result {
            close.set(true);
        }
    };
    // Warm up so the modal area exists.
    for _ in 0..3 {
        let _ = ctx.run(input.clone(), |ctx| draw(ctx));
    }

    // A click far from the centred dialog (top-left of the window) must not
    // dismiss it.
    let pos = egui::pos2(20.0, 20.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    input.events = vec![egui::Event::PointerMoved(pos), button(pos, true)];
    let _ = ctx.run(input.clone(), |ctx| draw(ctx));
    input.events = vec![button(pos, false)];
    let _ = ctx.run(input.clone(), |ctx| draw(ctx));
    assert!(!close.get(), "a backdrop click must not dismiss a dialog");

    // Dragging the backdrop (which covers the borderless title bar) starts a
    // window drag instead.
    input.events = vec![egui::Event::PointerMoved(pos), button(pos, true)];
    let _ = ctx.run(input.clone(), |ctx| draw(ctx));
    input.events = vec![egui::Event::PointerMoved(pos + egui::vec2(40.0, 30.0))];
    let output = ctx.run(input.clone(), |ctx| draw(ctx));
    let dragging = output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|viewport| {
            viewport
                .commands
                .iter()
                .any(|command| matches!(command, egui::ViewportCommand::StartDrag))
        })
        .unwrap_or(false);
    assert!(dragging, "dragging the backdrop must start a window drag");
    input.events = vec![button(pos + egui::vec2(40.0, 30.0), false)];
    let _ = ctx.run(input.clone(), |ctx| draw(ctx));
    assert!(
        !close.get(),
        "dragging the backdrop must not dismiss a dialog"
    );

    // Escape still dismisses it (keyboard users are not trapped).
    input.events = vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }];
    let _ = ctx.run(input, |ctx| draw(ctx));
    assert!(close.get(), "Escape must dismiss the dialog");
}

#[test]
fn parses_openrouter_model_metadata() {
    let json = serde_json::json!({
        "data": [{
            "id": "anthropic/claude-sonnet-4.5",
            "context_length": 200000,
            "top_provider": { "max_completion_tokens": 64000 },
            "architecture": {
                "input_modalities": ["text", "image"],
                "output_modalities": ["text"]
            },
            "supported_parameters": ["tools", "reasoning"]
        }]
    });
    let entries = parse_openrouter_models(&json);
    let (_, meta) = entries
        .iter()
        .find(|(key, _)| key.starts_with("openrouter/"))
        .expect("entry");
    assert_eq!(meta.context_tokens, Some(200_000));
    assert_eq!(meta.max_output_tokens, Some(64_000));
    assert_eq!(meta.input, vec!["text", "image"]);
    assert_eq!(meta.output, vec!["text"]);
    assert!(meta.tools && meta.reasoning);
    assert!(entries.iter().any(|(key, _)| key == "model/claudesonnet45"));
}

#[test]
fn pager_paints_dots_without_labels() {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let mut output = ctx.run(input.clone(), |_| {});
    for _ in 0..3 {
        output = ctx.run(input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(760.0);
                setup_pager(ui, 0);
            });
        });
    }
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        painted_text(&clipped.shape, &mut texts);
    }
    assert!(
        texts.is_empty(),
        "pager dots must not paint labels: {texts:?}"
    );
    assert!(output.shapes.len() >= 3, "expected three dots");
}

#[test]
fn onboarding_illustrations_paint_shapes() {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 700.0),
        )),
        ..Default::default()
    };
    for step in 0..3 {
        let mut output = ctx.run(input.clone(), |_| {});
        for _ in 0..2 {
            output = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(20.0);
                    setup_illustration(ui, step, 600.0);
                });
            });
        }
        assert!(
            output.shapes.len() > 12,
            "illustration {step} painted only {} shapes",
            output.shapes.len()
        );
    }
}

#[test]
fn headless_modal_paints_its_content() {
    let (texts, shapes) = render_once("snap-content", |ui| {
        ui.label("hello snapshot");
        ui.label("second line");
    });
    assert!(shapes > 0, "a modal must paint shapes");
    let joined = texts.join("\n");
    assert!(joined.contains("Snapshot"), "title missing: {joined}");
    assert!(joined.contains("hello snapshot"), "body missing: {joined}");
    assert!(joined.contains("second line"), "body missing: {joined}");
}

#[test]
fn headless_render_is_deterministic() {
    let (first, shapes_a) = render_once("snap-determinism", |ui| {
        ui.label("deterministic");
    });
    let (second, shapes_b) = render_once("snap-determinism", |ui| {
        ui.label("deterministic");
    });
    assert_eq!(shapes_a, shapes_b, "shape count must be stable");
    assert_eq!(first, second, "painted text must be stable");
}

/// Icons paint without panicking and contribute nothing to the text layer
/// (they are vector textures, not glyphs) — guarding the "no icon font"
/// invariant.
#[test]
fn headless_icons_paint_as_shapes_not_text() {
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for icon in [
                icons::Icon::Home,
                icons::Icon::Close,
                icons::Icon::Folder,
                icons::Icon::Gear,
            ] {
                icons::icon(ui, icon, 16.0, theme::MUTED);
            }
        });
    });
    let mut shapes = 0;
    for clipped in &output.shapes {
        shapes += 1;
        painted_text(&clipped.shape, &mut texts);
    }
    assert!(shapes > 0, "icons must paint shapes");
    assert!(
        texts.iter().all(|text| !text.contains('\u{fffd}')),
        "icons must not produce missing-glyph boxes"
    );
}

/// Render three buttons in a frame with the given events; return their ids.
fn render_buttons(
    ctx: &egui::Context,
    base: &egui::RawInput,
    events: Vec<egui::Event>,
) -> Vec<egui::Id> {
    let mut raw = base.clone();
    raw.events = events;
    let mut ids = Vec::new();
    let _ = ctx.run(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for label in ["alpha", "beta", "gamma"] {
                ids.push(ui.button(label).id);
            }
        });
    });
    ids
}

fn key_event(shift: bool) -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers {
            shift,
            ..Default::default()
        },
    }
}

/// Keyboard-only run-through: Tab and Shift+Tab move focus across controls
/// in order, with no pointer input at all.
#[test]
fn keyboard_tab_cycles_focus_across_controls() {
    let ctx = egui::Context::default();
    let base = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    let _ = render_buttons(&ctx, &base, vec![]);
    // Tab walks forward through the three controls...
    let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
    let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
    let ids = render_buttons(&ctx, &base, vec![key_event(false)]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[2]));
    // ...and Shift+Tab walks back to the previous control (applied on the
    // following frame, per egui's focus model).
    let _ = render_buttons(&ctx, &base, vec![key_event(true)]);
    let ids = render_buttons(&ctx, &base, vec![]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
}

/// Icon buttons are keyboard-focusable (Tab can reach them), so an
/// icon-only control is operable without a pointer.
#[test]
fn icon_buttons_are_keyboard_focusable() {
    let ctx = egui::Context::default();
    let base = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    fn render_icons(
        ctx: &egui::Context,
        base: &egui::RawInput,
        events: Vec<egui::Event>,
    ) -> Vec<egui::Id> {
        let mut raw = base.clone();
        raw.events = events;
        let mut ids = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for icon in [icons::Icon::Home, icons::Icon::Gear] {
                    ids.push(icons::icon_button(ui, icon, 24.0, theme::MUTED).id);
                }
            });
        });
        ids
    }
    let _ = render_icons(&ctx, &base, vec![]);
    let ids = render_icons(&ctx, &base, vec![key_event(false)]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
    let ids = render_icons(&ctx, &base, vec![key_event(false)]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
}

fn escape_event() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    }
}

/// A keyboard-only walkthrough must not trap focus: Escape always releases
/// it, and Tab reaches text inputs as well as buttons.
#[test]
fn escape_releases_focus_and_tab_reaches_inputs() {
    let ctx = egui::Context::default();
    let base = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    let mut text = String::new();
    fn render(
        ctx: &egui::Context,
        base: &egui::RawInput,
        events: Vec<egui::Event>,
        text: &mut String,
    ) -> Vec<egui::Id> {
        let mut raw = base.clone();
        raw.events = events;
        let mut ids = Vec::new();
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ids.push(ui.button("first").id);
                ids.push(ui.add(egui::TextEdit::singleline(text)).id);
            });
        });
        ids
    }
    let _ = render(&ctx, &base, vec![], &mut text);
    // Tab reaches the button, then the text input.
    let ids = render(&ctx, &base, vec![key_event(false)], &mut text);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[0]));
    let ids = render(&ctx, &base, vec![key_event(false)], &mut text);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[1]));
    // Escape releases focus — no trap.
    let _ = render(&ctx, &base, vec![escape_event()], &mut text);
    assert_eq!(ctx.memory(|m| m.focused()), None);
}

/// The universal focus ring paints only when a control is focused (and never
/// panics otherwise), so a keyboard user can always see where focus is.
#[test]
fn focus_ring_paints_only_when_something_is_focused() {
    let base = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 400.0),
        )),
        ..Default::default()
    };
    fn shape_count(ctx: &egui::Context, base: &egui::RawInput, request: bool) -> usize {
        let out = ctx.run(base.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("focusable");
                if request {
                    response.request_focus();
                }
                paint_focus_ring(ctx, &[]);
            });
        });
        out.shapes.len()
    }
    let unfocused = shape_count(&egui::Context::default(), &base, false);
    let focused = shape_count(&egui::Context::default(), &base, true);
    assert!(
        focused > unfocused,
        "focused control must add a focus ring ({focused} vs {unfocused})"
    );
}

#[test]
fn github_remotes_normalize_to_web_urls() {
    assert_eq!(
        github_base("https://github.com/acme/demo.git").as_deref(),
        Some("https://github.com/acme/demo")
    );
    assert_eq!(
        github_base("git@github.com:acme/demo.git").as_deref(),
        Some("https://github.com/acme/demo")
    );
    assert_eq!(
        github_base("ssh://git@github.com/acme/demo").as_deref(),
        Some("https://github.com/acme/demo")
    );
    assert_eq!(github_base("https://gitlab.com/acme/demo"), None);
}

#[test]
fn browser_urls_get_a_scheme() {
    assert_eq!(normalize_url("localhost:5173"), "http://localhost:5173");
    assert_eq!(normalize_url("example.com"), "https://example.com");
    assert_eq!(normalize_url("http://a.test/x"), "http://a.test/x");
    assert_eq!(normalize_url("  "), "");
    assert_eq!(browser_target("localhost:5173"), "http://localhost:5173");
    assert_eq!(browser_target("example.com"), "https://example.com");
    assert_eq!(
        browser_target("rust egui tips"),
        "https://www.google.com/search?q=rust+egui+tips"
    );
    assert_eq!(browser_target("  "), "");
}
