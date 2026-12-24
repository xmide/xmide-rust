//! Running tests with `cargo test`: the commands for what the user asks, and what each test
//! did, from what they print. Nothing here calls the IDE.
//!
//! Only the nightly compiler prints results for programs to read, so they are read as people
//! do. Cargo runs one program with tests after another and prints its name, on one output;
//! what the program prints is on the other, without saying whose it is. They come in the same
//! order.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::mem;

use xm_plugin_api::guest::tests::{TestResult, TestState};

use crate::cargo;

/// One `cargo test`.
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub args: Vec<String>,
    /// The ids of the tests it runs.
    pub tests: BTreeSet<String>,
}

/// The commands that run the tests with these ids, each standing for everything under it, or
/// all without any. `known` has the ids of every test of the workspace. (See `test_items.rs`
/// for what is in an id.)
pub fn commands(asked: &[String], known: &BTreeSet<String>) -> Vec<Command> {
    // `--tests` is also the tests of libraries and binaries, but not those in comments, which
    // are not in the list.
    let under = |id: &str, separator: &str| {
        let start = format!("{id}{separator}");
        let tests = known
            .iter()
            .filter(move |it| *it == id || it.starts_with(&start));
        tests.cloned().collect::<BTreeSet<_>>()
    };
    if asked.is_empty() {
        return vec![command(&["--workspace", "--tests"], &[], known.clone())];
    }
    let mut packages = Vec::new();
    let mut tests = BTreeSet::new();
    // For each target, the tests asked of it, or `None` for all.
    let mut targets: BTreeMap<String, Option<BTreeSet<String>>> = BTreeMap::new();
    for id in asked {
        match &id.splitn(4, '/').collect::<Vec<_>>()[..] {
            [package] => {
                packages.extend(["--package", package]);
                tests.extend(under(id, "/"));
            }
            [_, _, _] => drop(targets.insert(id.clone(), None)),
            [package, kind, name, _] => {
                let target = targets.entry(format!("{package}/{kind}/{name}"));
                if let Some(tests) = target.or_insert_with(|| Some(BTreeSet::new())) {
                    tests.extend(under(id, "::"));
                }
            }
            _ => {}
        }
    }
    let mut commands = Vec::new();
    if !packages.is_empty() {
        packages.push("--tests");
        commands.push(command(&packages, &[], tests.clone()));
    }
    for (target, some) in targets {
        let all = under(&target, "/");
        let [package, kind, name] = target.split('/').collect::<Vec<_>>()[..] else {
            continue;
        };
        let wanted = some.as_ref().unwrap_or(&all);
        if wanted.is_subset(&tests) {
            continue; // With its package, or no longer there.
        }
        let flag = format!("--{kind}");
        let mut options = vec!["--package", package, &flag];
        if kind != "lib" {
            options.push(name);
        }
        let start = target.len() + 1;
        let names: Vec<&str> = match &some {
            Some(tests) => tests.iter().map(|id| &id[start..]).collect(),
            None => Vec::new(),
        };
        commands.push(command(&options, &names, wanted.clone()));
    }
    commands
}

/// `names` are those of the tests to run in the targets of `options`, or none for all.
fn command(options: &[&str], names: &[&str], tests: BTreeSet<String>) -> Command {
    let mut args = vec![
        "test",
        // The tests of the next crates are run also if one fails.
        "--no-fail-fast",
        "--color",
        "never",
        // What was built goes to one output for programs to read, and errors to the other.
        "--message-format",
        "json-render-diagnostics",
    ];
    args.extend(options);
    if !names.is_empty() {
        args.extend(["--", "--exact"]);
        args.extend(names);
    }
    let args = args.into_iter().map(str::to_owned).collect();
    Command { args, tests }
}

/// Something to tell the IDE of a run.
#[derive(Debug)]
pub enum Event {
    /// How a test went.
    Report { test: String, result: TestResult },
    /// Text for the user to read.
    Output(String),
}

/// A result with nothing else to say.
pub fn result(state: TestState) -> TestResult {
    TestResult {
        state,
        message: None,
        file: None,
        line: None,
        duration_ms: None,
    }
}

/// A program with tests that cargo started.
struct Program {
    /// The name of its file. That of its target may come later, from the other output.
    file: String,
    /// Whether it said that it ended.
    is_done: bool,
    /// How it ended, if cargo says that it was not as it should.
    crash: Option<String>,
}

/// Reads what one [`Command`] prints.
pub struct Reader {
    root: String,
    /// The tests it runs that have no result yet.
    left: BTreeSet<String>,
    tests: BTreeSet<String>,
    stdout: Lines,
    stderr: Lines,
    /// The target of each program, by the name of its file.
    targets: HashMap<String, String>,
    /// Whether cargo does not say what it built, so that the target of a program is told
    /// from the line that says it is run.
    guesses: bool,
    /// In the order they were started.
    programs: Vec<Program>,
    /// How many of them have begun to print. The last is the one that does.
    begun: usize,
    /// Lines of a program whose name is still to come from the other output.
    waiting: VecDeque<String>,
    /// What a failed test printed, while it is being read.
    failure: Option<(String, String)>,
    /// The first error before any program was started, and where it is.
    error: Option<String>,
    error_place: Option<(String, u32)>,
}

impl Reader {
    /// For a command that runs `tests` of the workspace at `root`.
    pub fn new(root: String, tests: BTreeSet<String>) -> Self {
        Self {
            root,
            left: tests.clone(),
            tests,
            stdout: Lines::default(),
            stderr: Lines::default(),
            targets: HashMap::new(),
            programs: Vec::new(),
            begun: 0,
            waiting: VecDeque::new(),
            failure: None,
            error: None,
            error_place: None,
            guesses: false,
        }
    }

    /// For a command run under `cargo llvm-cov` (see `coverage.rs`), which does not pass on
    /// what cargo says it built: the target of each program is told from the line that
    /// says it is run, among those of the tests of the command.
    pub fn measured(mut self) -> Self {
        self.guesses = true;
        self
    }

    /// The target, among those of the tests of the command, of the program cargo says it
    /// runs as `what` from `file`: `unittests src/lib.rs` from `shop-5755a880e84d0e9e`,
    /// `tests/buy.rs` from `buy-0c1d`. The name of the file is the target's, with `_` for
    /// `-`; of several packages with such a target, the first that no program has yet.
    fn guess(&self, what: &str, file: &str) -> Option<String> {
        let name = file.strip_suffix(".exe").unwrap_or(file);
        let name = name.rsplit_once('-').map_or(name, |(name, _)| name);
        let source = what.strip_prefix("unittests ").unwrap_or(what);
        let kind = match source {
            _ if source.starts_with("tests/") => "test",
            _ if source.starts_with("examples/") => "example",
            _ if source.starts_with("benches/") => "bench",
            _ if source.ends_with("lib.rs") => "lib",
            _ => "bin",
        };
        // `package/kind/name` of each test.
        let target = |test: &String| {
            let mut parts = test.splitn(4, '/');
            let (package, its_kind, its_name) = (parts.next()?, parts.next()?, parts.next()?);
            (its_name.replace('-', "_") == name)
                .then(|| (its_kind == kind, format!("{package}/{its_kind}/{its_name}")))
        };
        let mut found: Vec<(bool, String)> = self.tests.iter().filter_map(target).collect();
        found.dedup();
        // Of the kind the line says, if there is one; a library can be anywhere.
        if found.iter().any(|(same_kind, _)| *same_kind) {
            found.retain(|(same_kind, _)| *same_kind);
        }
        let taken = |target: &String| self.targets.values().any(|it| it == target);
        let free = found.iter().find(|(_, target)| !taken(target));
        free.or(found.first()).map(|(_, target)| target.clone())
    }

    pub fn printed(&mut self, is_stderr: bool, bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        match is_stderr {
            true => {
                for line in self.stderr.add(bytes) {
                    self.cargo_line(&line);
                    events.push(Event::Output(line + "\n"));
                }
            }
            false => {
                for line in self.stdout.add(bytes) {
                    self.program_line(line, &mut events);
                }
            }
        }
        self.read_waiting(false, &mut events);
        events
    }

    /// The command ended: what is left to say. Not for one that was cancelled.
    pub fn ended(&mut self, exit_code: Option<i32>) -> Vec<Event> {
        // The last line of each may have no end.
        let mut events = Vec::new();
        for is_stderr in [true, false] {
            let lines = if is_stderr {
                &self.stderr
            } else {
                &self.stdout
            };
            if !lines.0.is_empty() {
                events.extend(self.printed(is_stderr, b"\n"));
            }
        }
        self.read_waiting(true, &mut events);
        self.end_failure(&mut events);

        if self.programs.is_empty() && exit_code != Some(0) {
            let error = self.error.take();
            let error = error.unwrap_or_else(|| "cargo test failed".to_owned());
            events.extend(self.not_run(&error));
        }
        for index in 0..self.programs.len() {
            self.end_program(index, &mut events);
        }
        events
    }

    /// A program ended: if it did not say so, the tests it did not get to failed.
    fn end_program(&mut self, index: usize, events: &mut Vec<Event>) {
        let program = &mut self.programs[index];
        let target = self.targets.get(&program.file);
        let Some(target) = target.filter(|_| !program.is_done) else {
            return;
        };
        program.is_done = true;
        let how = program.crash.take().map(|how| format!(": {how}"));
        let how = how.unwrap_or_default();
        let start = format!("{target}/");
        let (its, left): (BTreeSet<_>, _) = mem::take(&mut self.left)
            .into_iter()
            .partition(|test| test.starts_with(&start));
        self.left = left;
        events.extend(its.into_iter().map(|test| {
            let result = TestResult {
                message: Some(format!("The program ended before this test did{how}")),
                ..result(TestState::Failed)
            };
            Event::Report { test, result }
        }));
    }

    /// Says of every test that it could not be run, and why.
    pub fn not_run(&mut self, error: &str) -> Vec<Event> {
        let (file, line) = self.error_place.take().unzip();
        let result = TestResult {
            message: Some(format!("Not run: {error}")),
            file,
            line,
            ..result(TestState::Failed)
        };
        let tests = mem::take(&mut self.left).into_iter();
        let report = |test| Event::Report {
            test,
            result: result.clone(),
        };
        tests.map(report).collect()
    }

    /// A line of what cargo itself prints.
    fn cargo_line(&mut self, line: &str) {
        let text = line.trim_start();
        if let Some(program) = text.strip_prefix("Running ") {
            // `unittests src/lib.rs (target/debug/deps/shop-5755a880e84d0e9e)`
            let (what, file) = program.rsplit_once('(').unwrap_or((program, ""));
            let file = cargo::file_name(file.trim_end_matches(')'));
            if self.guesses
                && !self.targets.contains_key(file)
                && let Some(target) = self.guess(what.trim(), file)
            {
                self.targets.insert(file.to_owned(), target);
            }
            self.programs.push(Program {
                file: file.to_owned(),
                is_done: false,
                crash: None,
            });
        } else if let Some(program) = self.programs.last_mut() {
            // `process didn't exit successfully: `...` (signal: 6, SIGABRT: ...)`
            if let Some(how) = text.strip_prefix("process didn't exit successfully: ") {
                let how = how.rsplit_once("` (").map(|(_, how)| how);
                program.crash = how.map(|how| how.trim_end_matches(')').to_owned());
            }
        } else if self.error.is_none() && line.starts_with("error") {
            let error = line.split_once(": ").map_or(line, |(_, error)| error);
            self.error = Some(error.to_owned());
        } else if self.error.is_some() && self.error_place.is_none() {
            let place = text.strip_prefix("--> ");
            self.error_place = place.and_then(|place| self.place(place));
        }
    }

    /// A line of the other output: first what was built, then what the programs print.
    fn program_line(&mut self, line: String, events: &mut Vec<Event>) {
        if self.begun == 0 && line.starts_with("{\"reason\":") {
            if let Some((target, file)) = cargo::test_program(&line) {
                self.targets.insert(file, target);
            }
            return;
        }
        self.waiting.push_back(line.clone());
        events.push(Event::Output(line + "\n"));
    }

    /// Reads the lines that wait, until one is of a program that cargo did not name yet. At
    /// the end there are no more names to come.
    fn read_waiting(&mut self, is_end: bool, events: &mut Vec<Event>) {
        while let Some(line) = self.waiting.pop_front() {
            if is_start(&line) {
                if self.begun == self.programs.len() && !is_end {
                    self.waiting.push_front(line);
                    return;
                }
                self.end_failure(events);
                // The one before may have crashed, which cargo said before it started this one.
                if self
                    .current()
                    .is_some_and(|program| program.crash.is_some())
                {
                    self.end_program(self.begun - 1, events);
                }
                self.begun = (self.begun + 1).min(self.programs.len());
            } else if line.starts_with("test result: ") {
                self.end_failure(events);
                if let Some(program) = self.current() {
                    program.is_done = true;
                }
            } else if let Some(name) = failure_of(&line) {
                self.end_failure(events);
                self.failure = Some((name.to_owned(), String::new()));
            } else if line == "failures:" {
                self.end_failure(events);
            } else if let Some((_, text)) = &mut self.failure {
                text.push_str(&line);
                text.push('\n');
            } else if let Some((name, state, message)) = test_of(&line)
                && let Some(test) = self.id_of(name)
            {
                self.left.remove(&test);
                let result = TestResult {
                    message: message.map(str::to_owned),
                    ..result(state)
                };
                events.push(Event::Report { test, result });
            }
        }
    }

    /// The program that prints now.
    fn current(&mut self) -> Option<&mut Program> {
        self.programs.get_mut(self.begun.checked_sub(1)?)
    }

    /// The id of the test `name` of the program that prints now. A program with a test runner
    /// of its own does not say that it starts: if the test is not of this one, it is of the
    /// next that has it.
    fn id_of(&mut self, name: &str) -> Option<String> {
        let first = self.begun.checked_sub(1)?;
        for (index, program) in self.programs.iter().enumerate().skip(first) {
            let target = self.targets.get(&program.file);
            let id = target.map(|target| format!("{target}/{name}"));
            if let Some(id) = id.filter(|id| self.tests.contains(id)) {
                self.begun = index + 1;
                return Some(id);
            }
        }
        None
    }

    /// What a failed test printed was read: it is said again, with why and where it failed.
    fn end_failure(&mut self, events: &mut Vec<Event>) {
        let Some((name, text)) = self.failure.take() else {
            return;
        };
        let Some(test) = self.id_of(&name) else {
            return;
        };
        // `thread 'tests::adds' (2706) panicked at shop/src/cart.rs:11:45:`, and the message.
        let panic = text.split_once(" panicked at ");
        let panic = panic.and_then(|(_, panic)| panic.split_once('\n'));
        let (place, message) = match panic {
            Some((place, message)) => (self.place(place.trim_end_matches(':')), message),
            None => (None, &*text),
        };
        let message = message.split("\nnote: run with `RUST_BACKTRACE").next();
        let message = message.unwrap_or_default().trim().to_owned();
        let (file, line) = place.unzip();
        let result = TestResult {
            message: (!message.is_empty()).then_some(message),
            file,
            line,
            ..result(TestState::Failed)
        };
        events.push(Event::Report { test, result });
    }

    /// The file and the line, from 0, in `shop/src/cart.rs:11:45`. `None` if it is not in the
    /// workspace, as when the standard library panics.
    fn place(&self, text: &str) -> Option<(String, u32)> {
        let mut parts = text.rsplitn(3, ':').skip(1);
        let line: u32 = parts.next()?.parse().ok()?;
        let file = parts.next()?.replace('\\', "/");
        let start = format!("{}/", self.root);
        let is_absolute = file.starts_with('/') || file.contains(':');
        match is_absolute {
            true => file.starts_with(&start).then_some(file),
            false => Some(start + &file),
        }
        .map(|file| (file, line.saturating_sub(1)))
    }
}

/// Whether the line is the first of a program with tests: `running 7 tests`.
fn is_start(line: &str) -> bool {
    let count = line.strip_prefix("running ");
    let count = count.and_then(|it| it.strip_suffix(" tests").or(it.strip_suffix(" test")));
    count.is_some_and(|count| count.parse::<usize>().is_ok())
}

/// The name of a test in `---- tests::adds stdout ----`.
fn failure_of(line: &str) -> Option<&str> {
    line.strip_prefix("---- ")?.strip_suffix(" stdout ----")
}

/// What `test tests::adds ... ok` says: the name, how it went, and why it was left out.
fn test_of(line: &str) -> Option<(&str, TestState, Option<&str>)> {
    let (name, outcome) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
    let name = name.strip_suffix(" - should panic").unwrap_or(name);
    let (outcome, message) = match outcome.split_once(", ") {
        Some((outcome, message)) => (outcome, Some(message)),
        None => (outcome, None),
    };
    let state = match outcome {
        "ok" => TestState::Passed,
        "FAILED" => TestState::Failed,
        "ignored" => TestState::Skipped,
        _ => return None,
    };
    Some((name, state, message))
}

/// Bytes that arrive cut anywhere, as lines.
#[derive(Default)]
pub struct Lines(Vec<u8>);

impl Lines {
    /// The lines that `bytes` end, without their ends.
    pub fn add(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let Some(end) = self.0.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let rest = self.0.split_off(end + 1);
        let whole = mem::replace(&mut self.0, rest);
        let whole = String::from_utf8_lossy(&whole);
        whole.lines().map(str::to_owned).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: [&str; 8] = [
        "prices/lib/prices/crashes",
        "prices/test/buy/same",
        "shop/lib/shop/cart::tests::adds",
        "shop/lib/shop/cart::tests::fails",
        "shop/lib/shop/cart::tests::panics",
        "shop/lib/shop/cart::tests::slow",
        "shop/lib/shop/top",
        "shop/test/buy/same",
    ];

    fn known() -> BTreeSet<String> {
        KNOWN.map(str::to_owned).into()
    }

    /// The commands for `asked`, without what they all have, each with how many tests it runs.
    fn asked(asked: &[&str]) -> Vec<(String, usize)> {
        let asked: Vec<_> = asked.iter().map(|it| (*it).to_owned()).collect();
        let commands = commands(&asked, &known());
        let shown = commands.iter().map(|command| {
            let args = command.args.join(" ");
            let start =
                "test --no-fail-fast --color never --message-format json-render-diagnostics ";
            let args = args.strip_prefix(start).expect("what they all have");
            (args.to_owned(), command.tests.len())
        });
        shown.collect()
    }

    #[test]
    fn each_thing_to_run_has_its_command() {
        let one = |args: &str, count| vec![(args.to_owned(), count)];
        assert_eq!(asked(&[]), one("--workspace --tests", 8));
        assert_eq!(asked(&["shop"]), one("--package shop --tests", 6));
        assert_eq!(asked(&["shop/lib/shop"]), one("--package shop --lib", 5));
        assert_eq!(
            asked(&["shop/test/buy"]),
            one("--package shop --test buy", 1)
        );
        let top = "--package shop --lib -- --exact top";
        assert_eq!(asked(&["shop/lib/shop/top"]), one(top, 1));
        let module = "--package shop --lib -- --exact cart::tests::adds cart::tests::fails \
                      cart::tests::panics cart::tests::slow";
        assert_eq!(asked(&["shop/lib/shop/cart"]), one(module, 4));

        // Several: what is in another of them is not run twice.
        let several = [
            "prices",
            "shop/lib/shop/top",
            "shop/lib/shop/cart::tests::adds",
            "prices/lib/prices/crashes",
            "shop/test/buy/same",
        ];
        let expected = [
            ("--package prices --tests", 2),
            ("--package shop --lib -- --exact cart::tests::adds top", 2),
            ("--package shop --test buy -- --exact same", 1),
        ];
        assert_eq!(
            asked(&several),
            expected.map(|(args, count)| (args.into(), count))
        );
        assert_eq!(asked(&["shop/lib/shop/gone"]), []);
    }

    /// What cargo prints of what it built, for a target of a package.
    fn built(package: &str, kind: &str, name: &str, file: &str) -> String {
        format!(
            r#"{{"reason":"compiler-artifact","package_id":"path+file:///ws/{package}#0.1.0","target":{{"kind":["{kind}"],"name":"{name}"}},"profile":{{"test":true}},"executable":"/ws/target/debug/deps/{file}"}}"#
        ) + "\n"
    }

    fn stdout() -> String {
        built("shop", "test", "buy", "buy-2")
            + &built("prices", "lib", "prices", "prices-1")
            + &built("prices", "test", "buy", "buy-1")
            + &built("shop", "lib", "shop", "shop-1")
            + "{\"reason\":\"build-finished\",\"success\":true}\n"
            + PROGRAMS
    }

    /// As cargo 1.99 and its programs print them; the first one crashes.
    const PROGRAMS: &str = "
running 1 test

running 1 test
test same ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 5 tests
test cart::tests::slow ... ignored, too slow
test cart::tests::adds ... ok
test top ... ok
test cart::tests::panics - should panic ... ok
test cart::tests::fails ... FAILED

failures:

---- cart::tests::fails stdout ----
about to fail

thread 'cart::tests::fails' (27067337) panicked at shop/src/cart.rs:11:45:
assertion `left == right` failed: the total is wrong
  left: 3
 right: 4
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    cart::tests::fails

test result: FAILED. 3 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 1 test
test same ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

";

    const STDERR: &str = "   Compiling shop v0.1.0 (/ws/shop)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.38s
     Running unittests src/lib.rs (target/debug/deps/prices-1)
error: test failed, to rerun pass `-p prices --lib`

Caused by:
  process didn't exit successfully: `/ws/target/debug/deps/prices-1` (signal: 6, SIGABRT: process abort signal)
     Running tests/buy.rs (target/debug/deps/buy-1)
     Running unittests src/lib.rs (target/debug/deps/shop-1)
error: test failed, to rerun pass `-p shop --lib`
     Running tests/buy.rs (target/debug/deps/buy-2)
error: 2 targets failed:
";

    /// The last result of each test, as a line, and the text.
    fn shown(events: Vec<Event>) -> (Vec<String>, String) {
        let (mut results, mut text) = (BTreeMap::new(), String::new());
        for event in events {
            match event {
                Event::Output(more) => text += &more,
                Event::Report { test, result } => {
                    let file = result.file.unwrap_or_default();
                    let place = result.line.map(|line| format!("{file}:{line}"));
                    let said = [result.message, place].into_iter().flatten();
                    let said: String = said.map(|it| format!(" | {it}")).collect();
                    results.insert(test.clone(), format!("{test} {:?}{said}", result.state));
                }
            }
        }
        let results = results.into_values();
        // The name of the enum depends on how the bindings are made.
        let results = results.map(|line| line.replace("TestState::", ""));
        (results.collect(), text)
    }

    const RESULTS: [&str; 8] = [
        "prices/lib/prices/crashes Failed | The program ended before this test did: \
         signal: 6, SIGABRT: process abort signal",
        "prices/test/buy/same Passed",
        "shop/lib/shop/cart::tests::adds Passed",
        "shop/lib/shop/cart::tests::fails Failed | assertion `left == right` failed: the total \
         is wrong\n  left: 3\n right: 4 | /ws/shop/src/cart.rs:10",
        "shop/lib/shop/cart::tests::panics Passed",
        "shop/lib/shop/cart::tests::slow Skipped | too slow",
        "shop/lib/shop/top Passed",
        "shop/test/buy/same Passed",
    ];

    #[test]
    fn every_test_has_its_result_whatever_the_order_of_the_outputs() {
        let stdout = stdout();
        // All of one and then the other, and both a few bytes at a time.
        for (out_size, err_size) in [(usize::MAX, 1), (1, usize::MAX), (40, 13), (7, 50)] {
            let mut reader = Reader::new("/ws".into(), known());
            let mut events = Vec::new();
            let mut out = stdout.as_bytes().chunks(out_size.min(stdout.len()));
            let mut err = STDERR.as_bytes().chunks(err_size.min(STDERR.len()));
            loop {
                let (out, err) = (out.next(), err.next());
                events.extend(reader.printed(false, out.unwrap_or_default()));
                events.extend(reader.printed(true, err.unwrap_or_default()));
                if out.is_none() && err.is_none() {
                    break;
                }
            }
            // A crash is said as soon as the next program starts.
            let is_crash =
                |event: &Event| matches!(event, Event::Report { test, .. } if test == KNOWN[0]);
            assert!(events.iter().any(is_crash));
            events.extend(reader.ended(Some(101)));
            let (results, text) = shown(events);
            assert_eq!(results, RESULTS, "{out_size} {err_size}");
            assert!(text.contains("about to fail\n") && text.contains("Compiling shop"));
            assert!(!text.contains("\"reason\""));
            assert_eq!(text.len(), PROGRAMS.len() + STDERR.len());
        }
    }

    #[test]
    fn a_program_with_its_own_runner_does_not_move_the_others() {
        let mut reader = Reader::new("/ws".into(), known());
        let built = built("shop", "test", "own", "own-1") + &built("shop", "lib", "shop", "shop-1");
        reader.printed(false, built.as_bytes());
        reader.printed(
            true,
            b"Running tests/own.rs (d/own-1)\nRunning src/lib.rs (d/shop-1)\n",
        );
        let text = "all is well\nrunning 1 test\ntest top ... ok\ntest unknown ... ok\n\
                    test result: ok. 2 passed\n";
        let mut events = reader.printed(false, text.as_bytes());
        events.extend(reader.ended(Some(0)));
        assert_eq!(shown(events).0, ["shop/lib/shop/top Passed"]);
    }

    #[test]
    fn a_measured_run_tells_the_targets_from_what_cargo_says_it_runs() {
        // No word of what was built: `cargo llvm-cov` does not pass it on.
        let mut tests = known();
        tests.insert("my-shop/bin/my-shop/tests::deals".to_owned());
        let mut reader = Reader::new("/ws".into(), tests).measured();
        let stderr = "info: cargo-llvm-cov currently setting cfg(coverage)
     Running unittests src/lib.rs (target/llvm-cov-target/debug/deps/prices-1a2b)
     Running tests/buy.rs (target/llvm-cov-target/debug/deps/buy-3c4d)
     Running unittests src/lib.rs (target/llvm-cov-target/debug/deps/shop-5e6f)
     Running tests/buy.rs (target/llvm-cov-target/debug/deps/buy-7a8b)
     Running unittests src/main.rs (target/llvm-cov-target/debug/deps/my_shop-9c0d)
";
        reader.printed(true, stderr.as_bytes());
        let stdout = "running 1 test\ntest crashes ... ok\ntest result: ok. 1 passed\n\
                      running 1 test\ntest same ... ok\ntest result: ok. 1 passed\n\
                      running 1 test\ntest top ... ok\ntest result: ok. 1 passed\n\
                      running 1 test\ntest same ... FAILED\ntest result: FAILED. 0 passed\n\
                      running 1 test\ntest tests::deals ... ok\ntest result: ok. 1 passed\n";
        let mut events = reader.printed(false, stdout.as_bytes());
        events.extend(reader.ended(Some(101)));
        // Two packages have a `buy`: the first is of the first, as cargo runs them.
        let expected = [
            "my-shop/bin/my-shop/tests::deals Passed",
            "prices/lib/prices/crashes Passed",
            "prices/test/buy/same Passed",
            "shop/lib/shop/top Passed",
            "shop/test/buy/same Failed",
        ];
        assert_eq!(shown(events).0[..5], expected);
    }

    #[test]
    fn code_that_does_not_compile_is_said_in_each_test() {
        let stderr = "   Compiling shop v0.1.0 (/ws/shop)
warning: unused variable: `x`
 --> shop/src/lib.rs:1:1
error[E0599]: no method named `sun` found
 --> shop/src/cart.rs:4:53
  |
error: could not compile `shop` (lib test) due to 1 previous error
";
        let tests: BTreeSet<_> = ["shop/lib/shop/top".to_owned()].into();
        let mut reader = Reader::new("/ws".into(), tests.clone());
        reader.printed(true, stderr.as_bytes());
        let failed = b"{\"reason\":\"build-finished\",\"success\":false}\n";
        assert!(reader.printed(false, failed).is_empty());
        let expected = "shop/lib/shop/top Failed | Not run: no method named `sun` found \
                        | /ws/shop/src/cart.rs:3";
        assert_eq!(shown(reader.ended(Some(101))).0, [expected]);

        // Cargo itself refuses.
        let mut reader = Reader::new("/ws".into(), tests.clone());
        reader.printed(
            true,
            b"error: package ID specification `shop` did not match\n",
        );
        let expected = "shop/lib/shop/top Failed | Not run: package ID specification `shop` \
                        did not match";
        assert_eq!(shown(reader.ended(Some(101))).0, [expected]);

        // Nothing to run is not an error: the test is gone.
        let mut reader = Reader::new("/ws".into(), tests);
        assert!(shown(reader.ended(Some(0))).0.is_empty());
    }

    #[test]
    fn a_place_outside_the_workspace_is_not_given() {
        let reader = Reader::new("/ws".into(), BTreeSet::new());
        let at = |file: &str, line| Some((file.to_owned(), line));
        assert_eq!(reader.place("src/a.rs:3:1"), at("/ws/src/a.rs", 2));
        assert_eq!(reader.place("/ws/src/a.rs:3:1"), at("/ws/src/a.rs", 2));
        assert_eq!(
            reader.place("/rustc/12ab/library/core/src/option.rs:3:1"),
            None
        );
        assert_eq!(reader.place("nowhere"), None);
    }
}
