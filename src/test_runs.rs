//! The runs of tests that are going: each is one `cargo test` after another, and what they
//! say is told to the IDE as it comes.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use xm_plugin_api::guest::process::{self, ProcessId};
use xm_plugin_api::guest::tests::{self, RunId, TestItem, TestState};
use xm_plugin_api::guest::{self, MessageLevel};

use crate::test_debug::Build;
use crate::test_output::{self, Command, Event, Reader};

#[derive(Default)]
struct Runs {
    /// The ids of the tests of each workspace, by its root.
    tests: HashMap<String, BTreeSet<String>>,
    /// By the cargo that is running.
    going: HashMap<ProcessId, Run>,
}

impl Runs {
    /// The tests of the workspace at `root` are not kept any more, and its runs are
    /// cancelled: the cargos to stop, which are finished as they end.
    fn forget(&mut self, root: &str) -> Vec<ProcessId> {
        self.tests.remove(root);
        let of_root = self.going.iter_mut().filter(|(_, run)| run.root == root);
        let cancelled = of_root.map(|(process, run)| {
            run.is_cancelled = true;
            *process
        });
        cancelled.collect()
    }
}

struct Run {
    id: RunId,
    root: String,
    /// What is left to run.
    commands: VecDeque<Command>,
    reading: Reading,
    is_cancelled: bool,
}

/// What the cargo of a run is for, and what reads what it prints.
enum Reading {
    Tests(Reader),
    /// The program of a test is built, to be debugged.
    Debug(Build),
}

static RUNS: LazyLock<Mutex<Runs>> = LazyLock::new(Mutex::default);

fn runs() -> MutexGuard<'static, Runs> {
    RUNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The tests of the workspace at `root` are `items`, with what groups them.
pub fn set_items(root: &str, items: &[TestItem]) {
    let groups = items.iter().filter_map(|item| item.parent.as_ref());
    let groups: BTreeSet<_> = groups.collect();
    let tests = items.iter().map(|item| &item.id);
    let tests = tests.filter(|id| !groups.contains(id)).cloned().collect();
    runs().tests.insert(root.to_owned(), tests);
}

/// The ids of the tests of the workspace at `root`, as the IDE was last given them.
pub fn tests_of(root: &str) -> BTreeSet<String> {
    runs().tests.get(root).cloned().unwrap_or_default()
}

/// The workspace at `root` is not open any more: nobody sees how its runs go.
pub fn forget(root: &str) {
    let stopped = runs().forget(root);
    stopped.into_iter().for_each(process::kill);
}

/// The IDE asks to run the tests with the ids `asked`, or all without any.
pub fn start(id: RunId, root: String, asked: &[String]) {
    let commands = match runs().tests.get(&root) {
        Some(known) => test_output::commands(asked, known),
        None => Vec::new(),
    };
    for test in commands.iter().flat_map(|command| &command.tests) {
        tests::report(id, test, &test_output::result(TestState::Running));
    }
    start_next(id, root, commands.into());
}

/// Starts the next command of a run, or ends it if there is none.
fn start_next(id: RunId, root: String, mut commands: VecDeque<Command>) {
    while let Some(command) = commands.pop_front() {
        let mut reader = Reader::new(root.clone(), command.tests);
        let options = process::SpawnOptions {
            program: "cargo".into(),
            args: command.args,
            cwd: Some(root.clone()),
            env: Vec::new(),
        };
        // In the background: what it prints is shown as the output of the run.
        match process::spawn_background(&options) {
            Ok(process) => {
                let run = Run {
                    id,
                    root,
                    commands,
                    reading: Reading::Tests(reader),
                    is_cancelled: false,
                };
                runs().going.insert(process, run);
                return;
            }
            Err(error) => tell(id, reader.not_run(&error)),
        }
    }
    tests::finish(id);
}

fn tell(id: RunId, events: Vec<Event>) {
    for event in events {
        match event {
            Event::Report { test, result } => tests::report(id, &test, &result),
            Event::Output(text) => tests::output(id, &text),
        }
    }
}

/// The IDE no longer wants a run. It is finished when its cargo has ended.
pub fn cancel(id: RunId) {
    let mut runs = runs();
    for (process, run) in runs.going.iter_mut().filter(|(_, run)| run.id == id) {
        run.is_cancelled = true;
        process::kill(*process);
    }
}

/// A process printed something. Nothing, if it is not of a run.
pub fn printed(process: ProcessId, is_stderr: bool, bytes: &[u8]) {
    if let Some(run) = runs().going.get_mut(&process) {
        match &mut run.reading {
            Reading::Tests(reader) => tell(run.id, reader.printed(is_stderr, bytes)),
            Reading::Debug(build) => tests::output(run.id, &build.printed(is_stderr, bytes)),
        }
    }
}

/// A process ended. Nothing, if it is not of a run.
pub fn ended(process: ProcessId, exit_code: Option<i32>) {
    let Some(run) = runs().going.remove(&process) else {
        return;
    };
    if run.is_cancelled {
        tests::finish(run.id);
        return;
    }
    match run.reading {
        Reading::Tests(mut reader) => {
            tell(run.id, reader.ended(exit_code));
            start_next(run.id, run.root, run.commands);
        }
        Reading::Debug(build) => {
            match build.ended(exit_code) {
                Ok(program) => {
                    let how = crate::launch(&program.file, &program.args, &program.cwd);
                    tests::debug(run.id, &how);
                }
                Err(refusal) => not_debugged(&refusal),
            }
            tests::finish(run.id);
        }
    }
}

/// The IDE asks to have the test with the id `test` debugged: cargo builds its program,
/// and when it has, the IDE is told what to debug.
pub fn debug(id: RunId, root: String, test: &str) {
    let Some((args, build)) = Build::of(test) else {
        return tests::finish(id);
    };
    let options = process::SpawnOptions {
        program: "cargo".into(),
        args,
        cwd: Some(root.clone()),
        env: Vec::new(),
    };
    match process::spawn_background(&options) {
        Ok(process) => {
            let run = Run {
                id,
                root,
                commands: VecDeque::new(),
                reading: Reading::Debug(build),
                is_cancelled: false,
            };
            runs().going.insert(process, run);
        }
        Err(error) => {
            not_debugged(&format!("Cargo could not be started: {error}"));
            tests::finish(id);
        }
    }
}

/// Tells the user why nothing is debugged. Why it was not built is in the output of the run.
fn not_debugged(refusal: &str) {
    let text = format!("{refusal}. The output of the tests may say why.");
    guest::show_message(MessageLevel::Error, &text);
}

#[cfg(test)]
mod tests_of_the_runs {
    use super::*;

    #[test]
    fn the_runs_of_a_closed_workspace_are_cancelled_and_its_tests_forgotten() {
        let mut runs = Runs::default();
        for (process, root) in [(1, "/shop"), (2, "/other"), (3, "/shop")] {
            runs.tests.insert(root.into(), BTreeSet::new());
            let run = Run {
                id: process + 10,
                root: root.into(),
                commands: VecDeque::new(),
                reading: Reading::Tests(Reader::new(root.into(), BTreeSet::new())),
                is_cancelled: false,
            };
            runs.going.insert(process, run);
        }
        let mut stopped = runs.forget("/shop");
        stopped.sort_unstable();
        assert_eq!(stopped, [1, 3]);
        // They are finished when their cargo ends.
        let cancelled = |process| runs.going[&process].is_cancelled;
        assert_eq!([1, 2, 3].map(cancelled), [true, false, true]);
        assert_eq!(runs.tests.keys().collect::<Vec<_>>(), ["/other"]);
        assert!(runs.forget("/nowhere").is_empty());
    }
}
