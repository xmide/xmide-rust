//! The Rust plugin of xmide.
//!
//! The language, the kind of project and rust-analyzer, which the IDE starts and talks to
//! itself, are in its manifest (`xmide-plugin.toml`). The component finds what can be run in a
//! workspace, and its tests, runs them and records profiles, has the panel that looks for crates, and tells
//! rust-analyzer what to check with.

mod cargo;
mod check;
mod coverage;
mod crates;
mod lenses;
mod profile;
mod runs;
mod sample_report;
mod source;
mod test_debug;
mod test_items;
mod test_output;
mod test_runs;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use xm_plugin_api::guest::{
    self, MessageLevel, Plugin, SettingValue, files,
    language_servers::{self, CommandOutcome, Locations},
    process,
    profiling::{ProfileId, ProfileRequest},
    run, tests,
    view::{Event, Patch, Tree},
};

use cargo::Workspace;
use check::{Checks, Step};
use lenses::Wanted;
use runs::{Answer, Discovery, Subject};
use test_items::Sources;

struct Rust;

/// The component stays loaded between calls, and is called by one thread.
static DISCOVERY: LazyLock<Mutex<Discovery>> = LazyLock::new(Mutex::default);

fn discovery() -> MutexGuard<'static, Discovery> {
    DISCOVERY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The crates browser, which is one for all the windows.
static BROWSER: LazyLock<Mutex<crates::Browser>> = LazyLock::new(Mutex::default);

fn browser() -> MutexGuard<'static, crates::Browser> {
    BROWSER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows the crates browser as it is now, where it is shown.
fn show_browser() {
    let tree = browser().tree();
    guest::update_view(crates::VIEW, &[Patch::SetTree(tree)]);
}

/// What was found in the files of each workspace, by its root.
static SOURCES: LazyLock<Mutex<HashMap<String, Sources>>> = LazyLock::new(Mutex::default);

/// How long the files of a workspace are read in one call. Every plugin waits meanwhile, and
/// the IDE stops one that takes five seconds.
const READING_TIME: Duration = Duration::from_secs(1);

/// The IDE asks about the workspace at `root`.
fn asked(root: String, subject: Subject) {
    let start = discovery().ask(&root, subject);
    if start {
        look(root, &[subject]);
    }
}

/// Asks cargo what is in the workspace at `root`. The answer comes when it ends, in
/// [`Plugin::handle_process_exit`].
fn look(root: String, subjects: &[Subject]) {
    let options = process::SpawnOptions {
        program: "cargo".into(),
        args: cargo::METADATA_ARGS.map(str::to_owned).to_vec(),
        cwd: Some(root.clone()),
        env: Vec::new(),
    };
    match process::spawn_background(&options) {
        Ok(process) => discovery().started(process, root, subjects),
        Err(error) => {
            let answer = discovery().not_started(root, error);
            give(answer);
        }
    }
}

/// Gives the IDE the tests of a workspace. Whether all of its files were read: otherwise it
/// has to be called again. The IDE drops them if it did not ask.
fn give_tests(root: &str, workspace: &Workspace) -> bool {
    let files = match files::list_files(root, &["*.rs".to_owned()]) {
        Ok(files) => files,
        Err(error) => {
            let text = format!("cannot look for the tests of {root}: {error}");
            guest::log(guest::LogLevel::Warn, &text);
            return true;
        }
    };
    let files = files.into_iter();
    let files = files.map(|file| (file.path, (file.size, file.modified)));
    let read = |path: &str| {
        let bytes = files::read_file(root, path).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let start = Instant::now();
    let is_late = || start.elapsed() > READING_TIME;
    let mut all = SOURCES.lock().unwrap_or_else(PoisonError::into_inner);
    let sources = all.entry(root.to_owned()).or_default();
    let found = test_items::find(root, workspace, &files.collect(), sources, read, is_late);
    if let Some(items) = &found {
        test_runs::set_items(root, items);
        tests::set_items(root, items);
    }
    found.is_some()
}

/// Gives the IDE what is in a workspace, and tells the user what is wrong with it. One that
/// cargo cannot read has nothing to run, and keeps the tests it had.
fn give(answer: Answer) {
    let entries = answer.workspace.as_ref().map(cargo::entries);
    let entries = entries.unwrap_or_default().into_iter();
    let configurations = entries.map(|entry| run::RunConfiguration {
        id: entry.id,
        label: entry.label,
        program: "cargo".into(),
        args: entry.args,
        // The root, as without one.
        cwd: None,
        env: Vec::new(),
        debug: entry.debug.map(|it| debug_part(&answer.root, it)),
    });
    run::set_configurations(&answer.root, &configurations.collect::<Vec<_>>());
    if let Some(workspace) = &answer.workspace {
        // Crates are added to one of its packages.
        let names = workspace.packages().iter().map(|it| it.name.clone());
        browser().set_packages(&answer.root, names.collect());
        show_browser();
    }
    if let Some(problem) = answer.problem {
        let root = Path::new(&answer.root);
        let name = root.file_name().unwrap_or(root.as_os_str());
        let text = format!("Cargo cannot read {}: {problem}", name.to_string_lossy());
        guest::show_message(MessageLevel::Error, &text);
    }
    let workspace = answer.workspace.as_ref();
    let is_done = workspace.is_none_or(|workspace| give_tests(&answer.root, workspace));
    if answer.again || !is_done {
        look(answer.root, &[Subject::Runs, Subject::Tests]);
    }
}

/// What each project is checked with when a file is saved.
static CHECKS: LazyLock<Mutex<Checks>> = LazyLock::new(Mutex::default);

fn checks() -> MutexGuard<'static, Checks> {
    CHECKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The language server and the setting of the manifest that says what it checks with.
const SERVER: &str = "rust-analyzer";
const CHECK_SETTING: &str = "check";

/// Has the project at `root` checked with what the setting says for it.
fn choose_check(root: &str) {
    let chosen = guest::get_setting(CHECK_SETTING, Some(root));
    let clippy = matches!(chosen, Some(SettingValue::Text(command)) if command == "clippy");
    let step = checks().choose(root, clippy);
    if let Some(step) = step {
        take_check_step(root, step);
    }
}

fn take_check_step(root: &str, step: Step) {
    match step {
        Step::Probe => {
            let options = process::SpawnOptions {
                program: "cargo".into(),
                args: check::PROBE_ARGS.map(str::to_owned).to_vec(),
                cwd: Some(root.to_owned()),
                env: Vec::new(),
            };
            match process::spawn_background(&options) {
                Ok(process) => checks().started(process, root.to_owned()),
                // Without cargo, which the user is told of when it is asked what can be run.
                Err(error) => guest::log(guest::LogLevel::Warn, &error),
            }
        }
        Step::Give(command) => {
            let given = language_servers::set_settings(SERVER, root, &check::settings(command));
            if let Err(error) = given {
                guest::log(guest::LogLevel::Error, &error);
            }
        }
        Step::TellMissing => {
            let name = Path::new(root).file_name().unwrap_or(root.as_ref());
            let text = format!(
                "Clippy is not installed for {}, which is checked with cargo check. To install \
                 it, run in its folder: rustup component add clippy",
                name.to_string_lossy()
            );
            guest::show_message(MessageLevel::Warning, &text);
        }
    }
}

/// The debugger of the manifest.
const DEBUGGER: &str = "lldb";

/// What lldb is told before it loads the program, so that it shows a `String`, a `Vec`
/// and the like as what they hold: the scripts that come with Rust for it, of the toolchain
/// of the project, as `rust-lldb` loads them. The older ones need the second file too. Where
/// there is none nothing is said, and the values are shown as they are made.
const LOAD_FORMATTERS: &str = concat!(
    "script import os, subprocess; ",
    "_xm = subprocess.run(['rustc', '--print', 'sysroot'], capture_output=True, text=True)",
    ".stdout.strip() + '/lib/rustlib/etc/'; ",
    "_ = os.path.exists(_xm + 'lldb_lookup.py') and lldb.debugger.HandleCommand(",
    "'command script import \"' + _xm + 'lldb_lookup.py\"'); ",
    "_ = os.path.exists(_xm + 'lldb_commands') and lldb.debugger.HandleCommand(",
    "'command source -s true \"' + _xm + 'lldb_commands\"')",
);

/// How a program of the workspace at `root` is debugged: cargo builds it, and lldb is
/// given the file that leaves, to run in the root, as `cargo run` does.
fn debug_part(root: &str, debugged: cargo::Debugged) -> run::RunDebug {
    let mut part = launch(&debugged.file, &[], root);
    part.build = Some(run::BuildStep {
        program: "cargo".into(),
        args: debugged.build_args,
        cwd: None,
        env: Vec::new(),
    });
    part
}

/// What lldb is told to start `program`, which is there, with `args` in the folder `cwd`.
fn launch(program: &str, args: &[String], cwd: &str) -> run::RunDebug {
    let arguments = serde_json::json!({
        "program": program,
        "args": args,
        "cwd": cwd,
        "initCommands": [LOAD_FORMATTERS],
    });
    run::RunDebug {
        debugger: DEBUGGER.into(),
        request: run::DebugRequest::Launch,
        arguments: arguments.to_string(),
        build: None,
    }
}

impl Plugin for Rust {
    fn activate() {
        guest::log(guest::LogLevel::Info, "Rust plugin activated");
    }

    fn render_view(_view_id: String) -> Tree {
        browser().tree()
    }

    fn handle_event(view_id: String, event: Event) {
        if view_id != crates::VIEW {
            return;
        }
        let cargo = browser().handle(&event);
        if let Some(cargo) = cargo {
            let options = process::SpawnOptions {
                program: "cargo".into(),
                args: cargo.args,
                cwd: cargo.cwd,
                env: Vec::new(),
            };
            match process::spawn_background(&options) {
                Ok(process) => browser().started(process),
                Err(error) => browser().not_started(&error),
            }
        }
        // What was typed is the IDE's to show: the rest may have changed.
        if !matches!(event, Event::InputChanged(_)) {
            show_browser();
        }
    }

    // A lens of rust-analyzer: what it asks for is something the IDE already has.
    fn run_server_command(
        _server: String,
        root: String,
        command: String,
        arguments: String,
    ) -> Result<CommandOutcome, String> {
        let tests = test_runs::tests_of(&root);
        Ok(match lenses::read(&command, &arguments, &tests)? {
            Wanted::RunTests(id) => CommandOutcome::RunTests(vec![id]),
            Wanted::DebugTest(id) => CommandOutcome::DebugTest(id),
            Wanted::Run(id) => CommandOutcome::Run(id),
            Wanted::Debug(id) => CommandOutcome::Debug(id),
            Wanted::Places(title, places) => {
                CommandOutcome::ShowLocations(Locations { title, places })
            }
        })
    }

    fn discover_tests(root: String, _project: String) {
        asked(root, Subject::Tests);
    }

    fn run_tests(run: tests::RunId, root: String, tests: Vec<String>) {
        test_runs::start(run, root, &tests);
    }

    fn debug_test(run: tests::RunId, root: String, test: String) {
        test_runs::debug(run, root, &test);
    }

    fn cancel_test_run(run: tests::RunId) {
        test_runs::cancel(run);
    }

    fn handle_settings_changed(keys: Vec<String>) {
        if keys.iter().any(|key| key == CHECK_SETTING) {
            let roots = checks().setting_changed();
            roots.iter().for_each(|root| choose_check(root));
        }
    }

    fn discover_run_configurations(root: String, _project: String) {
        choose_check(&root);
        asked(root, Subject::Runs);
    }

    fn start_profile(profile: ProfileId, request: ProfileRequest) {
        profile::start(profile, request);
    }

    fn stop_profile(profile: ProfileId) {
        profile::stop(profile);
    }

    fn handle_project_closed(root: String, _project: String) {
        discovery().forget(&root);
        checks().forget(&root);
        let mut sources = SOURCES.lock().unwrap_or_else(PoisonError::into_inner);
        sources.remove(&root);
        test_runs::forget(&root);
        browser().forget(&root);
        show_browser();
    }

    fn handle_process_output(
        process: process::ProcessId,
        output: process::OutputStream,
        bytes: Vec<u8>,
    ) {
        let is_stderr = matches!(output, process::OutputStream::Stderr);
        discovery().printed(process, is_stderr, &bytes);
        browser().printed(process, is_stderr, &bytes);
        test_runs::printed(process, is_stderr, &bytes);
        profile::printed(process, is_stderr, &bytes);
    }

    fn handle_process_exit(process: process::ProcessId, exit_code: Option<i32>) {
        test_runs::ended(process, exit_code);
        profile::ended(process, exit_code);
        let step = checks().ended(process, exit_code);
        if let Some((root, step)) = step {
            take_check_step(&root, step);
        }
        if browser().ended(process, exit_code) {
            show_browser();
        }
        let answer = discovery().ended(process, exit_code);
        if let Some(answer) = answer {
            give(answer);
        }
    }
}

xm_plugin_api::export_plugin!(Rust);

#[cfg(test)]
mod tests_of_the_manifest {
    use xm_plugin_api::{Capability, Manifest, SettingKind, SettingValue};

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
        assert_eq!(language.line_comment.as_deref(), Some("//"));
        let block = ("/*".to_owned(), "*/".to_owned());
        assert_eq!(language.block_comment, Some(block));
        // It would be in the way of a lifetime.
        assert_eq!(language.not_closed, ['\'']);

        let [server] = &manifest.language_servers[..] else {
            panic!("one language server");
        };
        assert_eq!(server.program, "rust-analyzer");
        let install = "rustup component add rust-analyzer";
        assert_eq!(server.install.as_deref(), Some(install));
        assert_eq!(server.languages, ["rust"]);
        assert_eq!(server.projects, ["cargo"]);
        // Without it the IDE refuses to start a server, or cargo for the plugin.
        assert_eq!(manifest.capabilities, [Capability::Process]);
    }

    #[test]
    fn a_setting_says_what_rust_analyzer_checks_with() {
        let manifest = manifest();
        let [setting] = &manifest.settings[..] else {
            panic!("one setting");
        };
        assert_eq!(setting.key, super::CHECK_SETTING);
        let commands = ["check", "clippy"].map(str::to_owned).to_vec();
        assert_eq!(setting.kind, SettingKind::Choice(commands));
        assert_eq!(setting.default, SettingValue::Text("check".into()));
        // The IDE only takes settings for a server that has some in the manifest.
        let server = &manifest.language_servers[0];
        assert_eq!(server.id, super::SERVER);
        assert!(server.settings.is_some());
    }

    #[test]
    fn what_cargo_writes_as_wrong_is_read_with_its_place() {
        let manifest = manifest();
        let [cargo] = &manifest.problems[..] else {
            panic!("one way to write a problem");
        };
        assert_eq!(cargo.projects, ["cargo"]);
        let lines = cargo.lines.iter().map(|line| regex::Regex::new(line));
        let lines: Vec<_> = lines.collect::<Result<_, _>>().unwrap();
        // As cargo build, clippy and test wrote it, and an error of cargo's own.
        let output = "   Compiling demo v0.1.0 (/demo)
error[E0308]: mismatched types
  --> src/other.rs:12:18
   |
12 |     let x: u32 = \"2\";
   |            ---   ^^^ expected `u32`, found `&str`

warning: length comparison to zero
 --> crates/shop/src/main.rs:6:8
  |
  = note: `#[warn(clippy::len_zero)]` on by default
help: remove `return`
  |
error: string values must be quoted, expected literal string
 --> Cargo.toml:7:7
warning: `demo` (bin \"demo\") generated 1 warning
error: could not compile `demo` (bin \"demo\") due to 1 previous error; 1 warning emitted
";
        let written: Vec<&str> = output.lines().collect();
        let pairs = written.windows(2);
        let found = pairs.filter_map(|pair| {
            let (what, place) = (lines[0].captures(pair[0])?, lines[1].captures(pair[1])?);
            let code = what.name("code").map_or("", |code| code.as_str());
            Some(format!(
                "{} {code}|{}|{} {} {}",
                &what["severity"],
                &what["message"],
                &place["file"],
                &place["line"],
                &place["column"]
            ))
        });
        let expected = [
            "error E0308|mismatched types|src/other.rs 12 18",
            "warning |length comparison to zero|crates/shop/src/main.rs 6 8",
            "error |string values must be quoted, expected literal string|Cargo.toml 7 7",
        ];
        assert_eq!(found.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn the_crates_browser_is_a_side_panel() {
        let manifest = manifest();
        let [view] = &manifest.views[..] else {
            panic!("one view");
        };
        assert_eq!(
            (view.id.as_str(), view.title.as_str()),
            (crate::crates::VIEW, "Crates")
        );
        // Nothing to add a crate to without one.
        assert_eq!(view.projects, ["cargo"]);
        assert_eq!(view.location, xm_plugin_api::ViewLocation::SidePanel);
    }

    #[test]
    fn only_the_top_of_a_workspace_is_a_project() {
        let manifest = manifest();
        let [project] = &manifest.projects[..] else {
            panic!("one kind of project");
        };
        assert!(project.marks("Cargo.lock"));
        // Each crate of a workspace has one: it marks only a folder that is in no project,
        // which a workspace without a Cargo.lock is.
        assert!(!project.marks("Cargo.toml") && project.marks_outside("Cargo.toml"));
        assert!(!project.marks_outside("Cargo.lock"));
        assert_eq!(manifest.run.expect("runs").projects, ["cargo"]);
        let tests = manifest.tests.expect("tests");
        // And one of them can be debugged.
        assert_eq!(
            (&tests.projects[..], tests.debug),
            (&["cargo".to_owned()][..], true)
        );
    }

    #[test]
    fn a_program_is_built_by_cargo_and_given_to_lldb_in_the_root() {
        let debugged = crate::cargo::Debugged {
            build_args: vec!["build".into(), "--bin".into(), "shop".into()],
            file: "/ws/target/debug/shop".into(),
        };
        let part = super::debug_part("/ws", debugged);
        assert_eq!(part.debugger, "lldb");
        let build = part.build.expect("built first");
        assert_eq!((build.program.as_str(), build.cwd), ("cargo", None));
        assert_eq!(build.args, ["build", "--bin", "shop"]);
        // What the IDE takes: a JSON object, in lldb-dap's terms.
        let arguments: serde_json::Value = serde_json::from_str(&part.arguments).unwrap();
        assert_eq!(arguments["program"], "/ws/target/debug/shop");
        assert_eq!(arguments["cwd"], "/ws");
        let commands = arguments["initCommands"].as_array().unwrap();
        assert!(commands[0].as_str().unwrap().contains("lldb_lookup.py"));
    }

    #[test]
    fn the_debugger_is_the_one_the_programs_name() {
        let manifest = manifest();
        let [debugger] = &manifest.debuggers[..] else {
            panic!("one debugger");
        };
        assert_eq!(debugger.id, super::DEBUGGER);
        assert_eq!(debugger.languages, ["rust"]);
        // Only for what can be run: a Rust file is not debugged by itself.
        let adapter = debugger.adapter.as_ref().expect("an adapter");
        assert!(adapter.configurations.is_empty());
        // What a run configuration is run with reaches the program it debugs.
        let launch = &adapter.launch;
        let named = [&launch.program, &launch.args, &launch.cwd, &launch.env];
        let named = named.map(|name| name.as_deref().expect("a name"));
        assert_eq!(named, ["program", "args", "cwd", "env"]);
        assert!(launch.env_as_list);
        let [flag, script] = &adapter.args[..] else {
            panic!("a shell script");
        };
        assert_eq!((adapter.program.as_str(), flag.as_str()), ("sh", "-c"));
        assert!(script.contains("exec lldb-dap") && script.contains("exec xcrun lldb-dap"));
        // It ends as the IDE expects when there is none, which is when it shows how to get it:
        // the IDE only knows that the shell found nothing, so the line has the name.
        assert!(script.trim_end().ends_with("exit 127"));
        assert!(adapter.install.as_ref().unwrap().contains("lldb-dap"));
    }

    #[test]
    fn the_icons_are_the_logo_in_a_colour_for_each_kind_of_theme() {
        let manifest = manifest();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |icon: Option<std::path::PathBuf>| {
            let icon = folder.join(icon.expect("an icon"));
            std::fs::read_to_string(&icon).unwrap_or_else(|error| panic!("{icon:?}: {error}"))
        };
        let (light, dark) = (read(manifest.icon), read(manifest.icon_dark));
        // The same drawing: only its one colour is another.
        assert!(light.starts_with("<svg ") && light.contains("fill=\"#000\""));
        assert_ne!(light, dark);
        assert_eq!(light.replace("fill=\"#000\"", "fill=\"#f2f2f2\""), dark);
    }

    #[test]
    fn rust_files_have_a_grammar_and_what_to_colour() {
        let manifest = manifest();
        let [rust] = &manifest.languages[..] else {
            panic!("not one language");
        };
        assert_eq!((&*rust.id, rust.name.as_deref()), ("rust", Some("Rust")));
        let grammar = rust.grammar.as_ref().expect("a grammar");
        let read = |file: &std::path::Path| {
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
            std::fs::read(&file).unwrap_or_else(|error| panic!("{file:?}: {error}"))
        };
        // The file is WebAssembly and exports the grammar under the name the IDE looks for.
        let file = read(&grammar.file);
        assert!(file.starts_with(b"\0asm"));
        let export = format!("tree_sitter_{}", grammar.name);
        assert!(file.windows(export.len()).any(|at| at == export.as_bytes()));
        let query = String::from_utf8(read(&grammar.highlights)).unwrap();
        assert!(query.contains("@keyword"));
        let injections = grammar
            .injections
            .as_ref()
            .expect("the strings with WIT or WAT");
        let query = String::from_utf8(read(injections)).unwrap();
        for language in ["wit", "wat"] {
            assert!(query.contains(&format!("(#set! injection.language \"{language}\")")));
        }
    }

    #[test]
    fn the_component_is_where_cargo_puts_it() {
        let manifest = manifest();
        let built = format!("{}.wasm", env!("CARGO_PKG_NAME").replace('-', "_"));
        assert_eq!(
            manifest.entry.as_deref().unwrap().to_string_lossy(),
            format!("target/wasm32-wasip2/release/{built}")
        );
        assert_eq!(manifest.version, env!("CARGO_PKG_VERSION"));
    }
}
