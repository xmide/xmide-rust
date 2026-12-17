//! The Rust plugin of xmide.
//!
//! What it adds so far is all in its manifest (`xmide-plugin.toml`): the language, the kind
//! of project and rust-analyzer, which the IDE starts and talks to itself. The component has
//! to answer every call of the plugin API, but the manifest asks for none of them.

use xm_plugin_api::guest::{
    self, NotificationId, Plugin, decorations, editor, process, tests,
    view::{Event, Node, NodeKind, Tree},
};

struct Rust;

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

    fn discover_run_configurations(_root: String, _project: String) {}

    fn handle_notification_closed(_: NotificationId, _action: Option<u32>) {}

    fn handle_process_output(_: process::ProcessId, _: process::OutputStream, _: Vec<u8>) {}

    fn handle_process_exit(_: process::ProcessId, _exit_code: Option<i32>) {}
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
        // Without it the IDE refuses to start a server.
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
