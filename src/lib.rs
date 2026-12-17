//! The Rust plugin of xmide.
//!
//! The language, the kind of project and rust-analyzer, which the IDE starts and talks to
//! itself, are in its manifest (`xmide-plugin.toml`). The component finds what can be run in a
//! workspace. It has to answer every call of the plugin API, but the manifest asks only for
//! some.

mod cargo;
mod runs;

use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use xm_plugin_api::guest::{
    self, MessageLevel, NotificationId, Plugin, decorations, editor, process, run, tests,
    view::{Event, Node, NodeKind, Tree},
};

use runs::{Answer, Discovery};

struct Rust;

/// The component stays loaded between calls, and is called by one thread.
static DISCOVERY: LazyLock<Mutex<Discovery>> = LazyLock::new(Mutex::default);

fn discovery() -> MutexGuard<'static, Discovery> {
    DISCOVERY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks cargo what can be run in the workspace at `root`. The answer comes when it ends, in
/// [`Plugin::handle_process_exit`].
fn look_for_programs(root: String) {
    let options = process::SpawnOptions {
        program: "cargo".into(),
        args: cargo::METADATA_ARGS.map(str::to_owned).to_vec(),
        cwd: Some(root.clone()),
        env: Vec::new(),
    };
    match process::spawn(&options) {
        Ok(process) => discovery().started(process, root),
        Err(error) => {
            let answer = discovery().not_started(root, error);
            give(answer);
        }
    }
}

/// Gives the IDE what can be run in a workspace, and tells the user what is wrong with it.
fn give(answer: Answer) {
    let labels = cargo::labels(&answer.programs);
    let configurations = answer.programs.iter().zip(labels);
    let configurations = configurations.map(|(program, label)| run::RunConfiguration {
        id: program.id(),
        label,
        program: "cargo".into(),
        args: program.run_args(),
        // The root, as without one.
        cwd: None,
        env: Vec::new(),
        debug: None,
    });
    run::set_configurations(&answer.root, &configurations.collect::<Vec<_>>());
    if let Some(problem) = answer.problem {
        let root = Path::new(&answer.root);
        let name = root.file_name().unwrap_or(root.as_os_str());
        let text = format!("Cargo cannot read {}: {problem}", name.to_string_lossy());
        guest::show_message(MessageLevel::Error, &text);
    }
    if answer.again {
        look_for_programs(answer.root);
    }
}

/// For the views the plugin does not have.
fn empty_tree() -> Tree {
    Tree {
        root: 1,
        nodes: vec![Node {
            id: 1,
            kind: NodeKind::Column,
            children: Vec::new(),
        }],
    }
}

impl Plugin for Rust {
    fn activate() {
        guest::log(guest::LogLevel::Info, "Rust plugin activated");
    }

    fn run_command(id: String) -> Result<(), String> {
        Err(format!("unknown command: {id}"))
    }

    fn render_view(_view_id: String) -> Tree {
        empty_tree()
    }

    fn handle_event(_view_id: String, _event: Event) {}

    fn open_editor(_editor_id: String, _: editor::InstanceId, _path: String) -> Tree {
        empty_tree()
    }

    fn handle_editor_event(_: editor::InstanceId, _event: Event) {}

    fn handle_editor_text(_: editor::InstanceId, _version: u64, _text: String) {}

    fn handle_editor_request(_: editor::InstanceId, _: editor::Request) -> Result<(), String> {
        Ok(())
    }

    fn handle_editor_moved(_: editor::InstanceId, _path: String) {}

    fn restore_tab(_: editor::InstanceId, _state: String) -> Result<Tree, String> {
        Err("the Rust plugin has no tabs to restore".into())
    }

    fn close_editor(_: editor::InstanceId) {}

    fn handle_document_opened(_: decorations::DocumentId, _path: String, _: Option<String>) {}

    fn handle_document_text(_: decorations::DocumentId, _version: u64, _text: String) {}

    fn handle_document_visible(_: decorations::DocumentId, _first: u32, _last: u32) {}

    fn handle_document_action(_: decorations::DocumentId, _action: String) {}

    fn handle_document_closed(_: decorations::DocumentId) {}

    fn discover_tests(_root: String, _project: String) {}

    fn run_tests(run: tests::RunId, _root: String, _tests: Vec<String>) {
        tests::finish(run);
    }

    fn cancel_test_run(_: tests::RunId) {}

    fn discover_run_configurations(root: String, _project: String) {
        let start = discovery().ask(&root);
        if start {
            look_for_programs(root);
        }
    }

    fn handle_notification_closed(_: NotificationId, _action: Option<u32>) {}

    fn handle_process_output(
        process: process::ProcessId,
        output: process::OutputStream,
        bytes: Vec<u8>,
    ) {
        let is_stderr = matches!(output, process::OutputStream::Stderr);
        discovery().printed(process, is_stderr, &bytes);
    }

    fn handle_process_exit(process: process::ProcessId, exit_code: Option<i32>) {
        let answer = discovery().ended(process, exit_code);
        if let Some(answer) = answer {
            give(answer);
        }
    }
}

xm_plugin_api::export_plugin!(Rust);

#[cfg(test)]
mod tests_of_the_manifest {
    use xm_plugin_api::{Capability, Manifest};

    /// The manifest as the IDE reads it.
    fn manifest() -> Manifest {
        Manifest::parse(include_str!("../xmide-plugin.toml")).expect("a manifest the IDE takes")
    }

    #[test]
    fn rust_files_have_a_language_and_rust_analyzer() {
        let manifest = manifest();
        let [language] = &manifest.languages[..] else {
            panic!("one language");
        };
        assert_eq!(language.id, "rust");
        assert!(language.matches("main.rs").is_some());
        assert!(language.matches("Cargo.toml").is_none());

        let [server] = &manifest.language_servers[..] else {
            panic!("one language server");
        };
        assert_eq!(server.program, "rust-analyzer");
        assert_eq!(server.languages, ["rust"]);
        assert_eq!(server.projects, ["cargo"]);
        // Without it the IDE refuses to start a server, or cargo for the plugin.
        assert_eq!(manifest.capabilities, [Capability::Process]);
    }

    #[test]
    fn only_the_top_of_a_workspace_is_a_project() {
        let manifest = manifest();
        let [project] = &manifest.projects[..] else {
            panic!("one kind of project");
        };
        assert!(project.marks("Cargo.lock"));
        // Each crate of a workspace has one.
        assert!(!project.marks("Cargo.toml"));
        assert_eq!(manifest.run.expect("runs").projects, ["cargo"]);
    }

    #[test]
    fn the_component_is_where_cargo_puts_it() {
        let manifest = manifest();
        let built = format!("{}.wasm", env!("CARGO_PKG_NAME").replace('-', "_"));
        assert_eq!(
            manifest.entry.to_string_lossy(),
            format!("target/wasm32-wasip2/release/{built}")
        );
        assert_eq!(manifest.version, env!("CARGO_PKG_VERSION"));
    }
}
