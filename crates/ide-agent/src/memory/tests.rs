//! Memory/vault tests.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("rush-memory-{tag}-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn input<'a>(
    title: &'a str,
    description: &'a str,
    body: &'a str,
    hubs: &'a [String],
) -> RememberInput<'a> {
    RememberInput {
        title,
        description,
        body,
        hubs,
    }
}

#[test]
fn slugify_is_stable_and_readable() {
    assert_eq!(slugify("Stale release rlibs"), "stale-release-rlibs");
    assert_eq!(slugify("  BUILD/daemon window! "), "build-daemon-window");
    assert_eq!(slugify(""), "note");
    assert_eq!(slugify("!!!"), "note");
}

#[test]
fn remember_creates_a_note_and_index() {
    let dir = temp_dir("create");
    let vault = Vault::new(&dir);
    let hub = vault
        .remember(
            input("Build", "how this project builds", "prose", &[]),
            false,
        )
        .unwrap();
    assert!(hub.wrote);
    assert_eq!(hub.slug, "build");

    let leaf = vault
        .remember(
            input(
                "Stale release rlibs",
                "clear the deps before rebuilding",
                "body",
                &["build".to_string()],
            ),
            false,
        )
        .unwrap();
    assert_eq!(leaf.slug, "stale-release-rlibs");

    let index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
    assert!(index.contains("[[build]] — how this project builds"));
    assert!(!index.contains("stale-release-rlibs"));

    let hub_file = std::fs::read_to_string(dir.join("build.md")).unwrap();
    assert!(hub_file.contains(MEMBERS_START));
    assert!(hub_file.contains("[[stale-release-rlibs]]"));

    assert_eq!(vault.members("build").len(), 1);
    assert_eq!(vault.backlinks("build").len(), 0);
    assert!(vault.unreachable().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn regeneration_is_idempotent() {
    let dir = temp_dir("idempotent");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "d", "prose", &[]), false)
        .unwrap();
    vault
        .remember(input("Leaf", "d2", "b", &["build".to_string()]), false)
        .unwrap();
    let before_hub = std::fs::read_to_string(dir.join("build.md")).unwrap();
    let before_index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
    vault.regenerate().unwrap();
    vault.regenerate().unwrap();
    assert_eq!(
        before_hub,
        std::fs::read_to_string(dir.join("build.md")).unwrap()
    );
    assert_eq!(
        before_index,
        std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remember_dedupes_by_title_unless_replaced() {
    let dir = temp_dir("dedupe");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "first", "one", &[]), false)
        .unwrap();
    let dup = vault
        .remember(input("build", "second", "two", &[]), false)
        .unwrap();
    assert!(!dup.wrote);
    assert!(dup.warnings[0].contains("already exists"));
    assert_eq!(vault.get("build").unwrap().description, "first");

    let replaced = vault
        .remember(input("Build", "second", "two", &[]), true)
        .unwrap();
    assert!(replaced.wrote && replaced.replaced);
    assert_eq!(vault.get("build").unwrap().description, "second");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slug_collision_gets_a_suffix() {
    let dir = temp_dir("collision");
    let vault = Vault::new(&dir);
    // A file that is not a valid note still owns the slug, so a new note
    // must not overwrite it.
    std::fs::write(dir.join("a-b.md"), "not a note").unwrap();
    let second = vault
        .remember(input("A B", "two", "y", &[]), false)
        .unwrap();
    assert_eq!(second.slug, "a-b-2");
    assert!(second.warnings[0].contains("was taken"));
    assert_eq!(
        std::fs::read_to_string(dir.join("a-b.md")).unwrap(),
        "not a note"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_hub_is_rejected_with_the_hub_list() {
    let dir = temp_dir("unknown-hub");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "d", "b", &[]), false)
        .unwrap();
    let err = vault
        .remember(input("Leaf", "d", "b", &["nope".to_string()]), false)
        .unwrap_err();
    match err {
        MemoryError::UnknownHub(hub, list) => {
            assert_eq!(hub, "nope");
            assert!(list.contains("build"));
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(vault.get("leaf").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn index_cannot_be_a_hub() {
    let dir = temp_dir("index-hub");
    let vault = Vault::new(&dir);
    let err = vault
        .remember(input("Leaf", "d", "b", &["index".to_string()]), false)
        .unwrap_err();
    assert!(matches!(err, MemoryError::Invalid(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_hub_and_cycles_are_supported() {
    let dir = temp_dir("multi");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "d", "b", &[]), false)
        .unwrap();
    vault
        .remember(input("Gotchas", "d", "b", &[]), false)
        .unwrap();
    vault
        .remember(input("A", "d", "b", &["build".to_string()]), false)
        .unwrap();
    vault
        .remember(
            input("B", "d", "b", &["build".to_string(), "gotchas".to_string()]),
            false,
        )
        .unwrap();
    // A hub that belongs to another hub: still reachable.
    vault
        .remember(input("Sub", "d", "b", &["build".to_string()]), false)
        .unwrap();
    assert_eq!(vault.members("build").len(), 3);
    assert_eq!(vault.members("gotchas").len(), 1);
    assert!(vault.unreachable().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forget_refuses_a_hub_with_members_then_reparents_on_cascade() {
    let dir = temp_dir("forget");
    let vault = Vault::new(&dir);
    vault.remember(input("Root", "d", "b", &[]), false).unwrap();
    vault
        .remember(input("Build", "hub", "b", &["root".to_string()]), false)
        .unwrap();
    vault
        .remember(input("Leaf", "d", "b", &["build".to_string()]), false)
        .unwrap();

    let err = vault.forget("build", false).unwrap_err();
    assert!(matches!(err, MemoryError::HubHasMembers(_, _)));
    assert!(vault.get("build").is_some());

    let result = vault.forget("build", true).unwrap();
    assert_eq!(result.slug, "build");
    assert_eq!(result.reparented, vec!["leaf".to_string()]);
    assert!(vault.get("build").is_none());
    // The leaf moved up to the removed hub's own hub.
    assert_eq!(vault.get("leaf").unwrap().hubs, vec!["root".to_string()]);
    assert!(vault.unreachable().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forget_reports_dangling_links_without_rewriting_them() {
    let dir = temp_dir("dangling");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "d", "b", &[]), false)
        .unwrap();
    vault
        .remember(
            input(
                "Leaf",
                "d",
                "see [[build]] for details",
                &["build".to_string()],
            ),
            false,
        )
        .unwrap();
    let result = vault.forget("build", true).unwrap();
    assert_eq!(result.references, vec!["leaf".to_string()]);
    let leaf = std::fs::read_to_string(dir.join("leaf.md")).unwrap();
    assert!(leaf.contains("[[build]]"), "prose must not be rewritten");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn links_ignore_code_fences() {
    let body = "see [[real]]\n```\n[[fake]]\n```\nand [[other|alias]]";
    let links = links_in(body);
    assert_eq!(links, vec!["real".to_string(), "other".to_string()]);
}

#[test]
fn authored_body_strips_the_generated_section() {
    let dir = temp_dir("strip");
    let vault = Vault::new(&dir);
    vault
        .remember(input("Build", "d", "prose", &[]), false)
        .unwrap();
    vault
        .remember(
            input("Leaf", "leaf desc", "body", &["build".to_string()]),
            false,
        )
        .unwrap();
    let hub = vault.get("build").unwrap();
    assert!(!hub.authored_body().contains(MEMBERS_START));
    assert!(hub.authored_body().contains("prose"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preferences_add_dedupe_remove_and_cap() {
    let dir = temp_dir("prefs");
    let prefs = Preferences::new(dir.join("preferences.md"));
    assert!(prefs.add("Prefer diffs").unwrap().is_added());
    assert!(!prefs.add("prefer diffs").unwrap().is_added());
    assert_eq!(prefs.load(), vec!["Prefer diffs".to_string()]);
    assert_eq!(
        prefs.remove("diffs").unwrap(),
        Some("Prefer diffs".to_string())
    );
    assert!(prefs.load().is_empty());

    for i in 0..MAX_PREFERENCES {
        prefs.add(&format!("rule {i}")).unwrap();
    }
    let err = prefs.add("one too many").unwrap_err();
    assert!(matches!(err, MemoryError::PreferencesFull(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_ranks_and_requires_every_term() {
    let dir = temp_dir("search");
    let vault = Vault::new(&dir);
    vault
        .remember(
            input(
                "Vulkan memory",
                "wgpu backend notes",
                "gl renders black",
                &[],
            ),
            false,
        )
        .unwrap();
    vault
        .remember(input("Other", "unrelated", "wgpu is fine", &[]), false)
        .unwrap();

    let hits = search_vault(&vault, "wgpu", 8);
    assert_eq!(hits.len(), 2);
    assert_eq!(
        hits[0].title, "Vulkan memory",
        "title hit outranks body hit"
    );

    let hits = search_vault(&vault, "wgpu black", 8);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "vulkan-memory");

    assert!(search_vault(&vault, "absent", 8).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_block_contains_prefs_and_hubs_but_not_leaves() {
    let root = temp_dir("prompt-root");
    let config = temp_dir("prompt-config");
    let vault = Vault::new(project_vault_dir(&root));
    vault
        .remember(input("Build", "how it builds", "prose", &[]), false)
        .unwrap();
    vault
        .remember(
            input(
                "Leaf fact",
                "secret leaf detail",
                "body",
                &["build".to_string()],
            ),
            false,
        )
        .unwrap();
    Preferences::new(preferences_path(&config))
        .add("Prefer diffs")
        .unwrap();

    let block = prompt_block(&root, &config);
    assert!(block.contains("Prefer diffs"));
    assert!(block.contains("[[build]] — how it builds"));
    assert!(!block.contains("secret leaf detail"));
    assert!(!block.contains("searchable app-wide vault"));

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&config);
}

#[test]
fn prompt_block_is_empty_without_memory() {
    let root = temp_dir("empty-root");
    let config = temp_dir("empty-config");
    assert_eq!(prompt_block(&root, &config), "");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&config);
}

#[test]
fn prompt_block_mentions_the_app_vault_only_when_it_has_notes() {
    let root = temp_dir("app-root");
    let config = temp_dir("app-config");
    let app = Vault::new(app_vault_dir(&config));
    app.remember(input("Past project", "what it was", "b", &[]), false)
        .unwrap();
    let block = prompt_block(&root, &config);
    assert!(block.contains("search_memory"));
    assert!(block.contains("app"));
    // The app vault's own index must not be injected.
    assert!(!block.contains("Past project"));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&config);
}

impl PreferenceAdd {
    fn is_added(&self) -> bool {
        matches!(self, PreferenceAdd::Added)
    }
}

#[test]
fn fuzzed_markdown_never_panics() {
    // Deterministic xorshift over a token soup full of brackets, fences and
    // sentinels, so the link/frontmatter/section parsers see adversarial
    // input.
    let mut state = 0xfeed_face_cafe_bee5u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let pieces = [
        "[[",
        "]]",
        "|",
        "#",
        "##",
        "Notes",
        "---",
        "\n",
        "```",
        "`",
        " ",
        "<-- members -->",
        "<-- hubs -->",
        "hubs: [",
        "]",
        "é",
        "布",
    ];
    for _ in 0..500 {
        let words = (next() % 30) as usize;
        let text: String = (0..words)
            .map(|_| pieces[(next() % pieces.len() as u64) as usize])
            .collect();
        let _ = links_in(&text);
        let _ = split_frontmatter(&text);
        let _ = with_members_section(&text, &[]);
        let _ = strip_member_section(&text);
    }
}
