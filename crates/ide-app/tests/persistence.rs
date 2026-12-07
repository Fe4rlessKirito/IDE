use ide_app::Core;
use ide_core::config::Config;
use ide_core::message::Message;
use ide_core::project::Project;

#[test]
fn sessions_survive_a_reload() {
    let root = std::env::temp_dir().join(format!("rush-sessions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let config = Config::with_defaults();
    let mut core = Core::from_config_with_root(config.clone(), root.clone());

    let project = Project::new("demo", root.join("workspace"));
    let project_id = project.id;
    core.config_mut().projects.push(project);

    let session = core.create_session(project_id, "first");
    core.save_messages(project_id, session.id, vec![Message::user("hello")])
        .expect("save messages");

    drop(core);

    let mut reloaded = Core::from_config_with_root(config, root.clone());
    reloaded.load_sessions(project_id);

    let sessions = reloaded.sessions(project_id);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "first");
    let full = reloaded
        .open_session(project_id, sessions[0].id)
        .expect("open session");
    assert_eq!(full.messages.len(), 1);
    assert_eq!(full.messages[0].text_content(), "hello");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn missing_session_file_is_not_an_error() {
    let root = std::env::temp_dir().join(format!("rush-sessions-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let mut core = Core::from_config_with_root(Config::with_defaults(), root.clone());
    let project = Project::new("demo", root.join("workspace"));
    let project_id = project.id;

    core.load_sessions(project_id);
    assert!(core.sessions(project_id).is_empty());

    let _ = std::fs::remove_dir_all(&root);
}
