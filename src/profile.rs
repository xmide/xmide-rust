//! Profiles of the programs of a workspace (decision-92 of the IDE): cargo builds one as it is
//! released, with the lines of its source, and it runs with macOS's `sample` looking at it (see
//! `record.sh`), whose report is told to the IDE.
//!
//! It is the `cargo run` of the configuration that does both, so what it runs, and the folder
//! and the variables that the program has, are those of any other time. What it runs the program
//! with, its runner, is given in the environment: first one that does nothing, which leaves it
//! built, and then the script. A runner of the project's own is not used.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use xm_plugin_api::guest::files;
use xm_plugin_api::guest::process::{self, ProcessId, SpawnOptions};
use xm_plugin_api::guest::profiling::{self, Frame, ProfileId, ProfileRequest, Sample};

use crate::runs::reason;
use crate::sample_report;

/// Records the program that it is given.
const RECORD: &str = include_str!("record.sh");

/// What `record.sh` exits with where there is no `sample`.
const NO_SAMPLE: i32 = 127;

/// How many samples are told at once.
const AT_ONCE: usize = 5000;

/// A profile that is not over.
struct Recording {
    profile: ProfileId,
    root: String,
    /// The folder of its files.
    folder: String,
    step: Step,
    /// The user wants no more of it.
    is_stopped: bool,
}

enum Step {
    /// Cargo builds the program, which is then recorded so.
    Build {
        record: SpawnOptions,
        stderr: Vec<u8>,
    },
    /// It runs.
    Record,
}

/// By the process of its step.
static RECORDINGS: LazyLock<Mutex<HashMap<ProcessId, Recording>>> = LazyLock::new(Mutex::default);

fn recordings() -> MutexGuard<'static, HashMap<ProcessId, Recording>> {
    RECORDINGS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The variables that name the runner of cargo, by the system the program is built for.
const RUNNERS: [&str; 6] = [
    "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER",
    "CARGO_TARGET_X86_64_APPLE_DARWIN_RUNNER",
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUNNER",
];

/// A runner that runs nothing.
const ONLY_BUILD: &str = "true";

/// One that is the script in `XMIDE_RECORD`. Cargo cuts it at its spaces, whatever is around
/// them, so the one inside its third word is written as the shell knows it.
const RECORD_RUNNER: &str = r#"sh -c eval${IFS}"$XMIDE_RECORD" record"#;

/// The options of `cargo run` that are followed by a value.
const WITH_VALUE: [&str; 17] = [
    "--bin",
    "--example",
    "--package",
    "-p",
    "--features",
    "-F",
    "--jobs",
    "-j",
    "--profile",
    "--target",
    "--target-dir",
    "--manifest-path",
    "--lockfile-path",
    "--message-format",
    "--color",
    "--config",
    "-Z",
];

/// How many of these arguments of a `cargo run` are its own: from the first that is no option
/// on, or after `--`, they are the program's.
fn own_options(args: &[String]) -> usize {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "--" || !arg.starts_with('-') {
            break;
        }
        at += match WITH_VALUE.contains(&arg.as_str()) {
            true => 2,
            false => 1,
        };
    }
    at.min(args.len())
}

/// What is recorded of a configuration that runs `program` with `args`.
#[derive(Debug, PartialEq, Eq)]
enum Recorded {
    /// What cargo runs with these arguments.
    ByCargo(Vec<String>),
    /// What the configuration says: some other program of the user's.
    Itself,
}

/// What to run for a configuration, or why it is not recorded.
fn recorded(program: &str, args: &[String]) -> Result<Recorded, String> {
    if program != "cargo" {
        return Ok(Recorded::Itself);
    }
    let run = args.iter().position(|arg| arg == "run" || arg == "r");
    // Before it there can only be options of cargo itself, such as +nightly.
    let run = run.filter(|at| args[..*at].iter().all(|arg| arg.starts_with(['+', '-'])));
    let Some(run) = run else {
        return Err("Only a program can be profiled: choose a binary or an example.".into());
    };
    let (before, after) = args.split_at(run + 1);
    let own = &after[..own_options(after)];
    // Said so it counts more than the variables: the program would not be recorded.
    if own.iter().any(|arg| arg.contains("runner")) {
        return Err("A program with a runner in its cargo arguments cannot be profiled.".into());
    }
    let profile = build_profile(own);
    let mut all = before.to_vec();
    if profile.is_none() {
        all.push("--release".into());
    }
    let profile = profile.unwrap_or_else(|| "release".into());
    // Its lines, whatever the files of the project say, and nothing taken out of it.
    for setting in ["debug=\"line-tables-only\"", "strip=\"none\""] {
        let setting = format!("profile.{profile}.{setting}");
        all.extend(["--config".into(), setting]);
    }
    all.extend(after.iter().cloned());
    Ok(Recorded::ByCargo(all))
}

/// The profile of cargo that the arguments of a build ask for, if they do.
fn build_profile(args: &[String]) -> Option<String> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--release" || arg == "-r" {
            return Some("release".into());
        }
        if arg == "--profile" {
            // As cargo calls it in the settings.
            return args.next().map(|name| settings_name(name));
        }
        if let Some(name) = arg.strip_prefix("--profile=") {
            return Some(settings_name(name));
        }
    }
    None
}

fn settings_name(profile: &str) -> String {
    match profile {
        "debug" => "dev".into(),
        name => name.into(),
    }
}

/// Why cargo built nothing, from what it printed: the first error of the compiler and where it
/// is, or what cargo itself says.
fn why_not_built(stderr: &str, root: &str) -> String {
    let mut lines = stderr.lines();
    let error = lines.find(|line| line.starts_with("error"));
    let place = lines
        .next()
        .and_then(|line| line.trim().strip_prefix("--> "));
    match error.zip(place) {
        Some((error, place)) => {
            let place = place.strip_prefix(root).unwrap_or(place);
            format!("{error} ({})", place.trim_start_matches('/'))
        }
        None => reason(stderr, root),
    }
}

/// What the script reads from its environment, for a program recorded in `folder`.
fn script_env(folder: &str) -> [(String, String); 1] {
    [("XMIDE_RECORD_FOLDER".into(), folder.into())]
}

/// How `start` is run to be recorded, with its files in `folder`.
fn record_options(folder: &str, start: SpawnOptions) -> SpawnOptions {
    let script = ["-c", RECORD, "record", &start.program].map(str::to_owned);
    let mut env = start.env;
    env.extend(script_env(folder));
    SpawnOptions {
        program: "sh".into(),
        args: script.into_iter().chain(start.args).collect(),
        env,
        ..start
    }
}

/// How `cargo`, a `cargo run`, only builds the program; and how it runs it to be recorded, with
/// its files in `folder`.
fn cargo_options(folder: &str, cargo: SpawnOptions) -> (SpawnOptions, SpawnOptions) {
    let with_runner = |runner: &str| {
        let mut options = SpawnOptions {
            program: cargo.program.clone(),
            args: cargo.args.clone(),
            cwd: cargo.cwd.clone(),
            env: cargo.env.clone(),
        };
        let runners = RUNNERS.map(|name| (name.to_owned(), runner.to_owned()));
        options.env.extend(runners);
        options
    };
    let mut record = with_runner(RECORD_RUNNER);
    record.env.push(("XMIDE_RECORD".into(), RECORD.into()));
    record.env.extend(script_env(folder));
    // It was built already: what is printed is the program's. Cargo refuses to be both, and a
    // project may say that it is verbose.
    for (name, value) in [
        ("CARGO_TERM_QUIET", "true"),
        ("CARGO_TERM_VERBOSE", "false"),
    ] {
        record.env.push((name.into(), value.into()));
    }
    (with_runner(ONLY_BUILD), record)
}

/// The IDE asks for a profile.
pub fn start(profile: ProfileId, request: ProfileRequest) {
    let ProfileRequest {
        root,
        configuration,
        folder,
        ..
    } = request;
    let recorded = match recorded(&configuration.program, &configuration.args) {
        Ok(recorded) => recorded,
        Err(error) => return profiling::fail(profile, &error),
    };
    let options = |args: Vec<String>| SpawnOptions {
        program: configuration.program.clone(),
        args,
        cwd: Some(configuration.cwd.clone().unwrap_or_else(|| root.clone())),
        env: configuration.env.clone(),
    };
    let step = match recorded {
        Recorded::Itself => {
            let start = record_options(&folder, options(configuration.args.clone()));
            process::spawn(&start).map(|process| (process, Step::Record))
        }
        Recorded::ByCargo(args) => {
            let (build, record) = cargo_options(&folder, options(args));
            let step = Step::Build {
                record,
                stderr: Vec::new(),
            };
            process::spawn_background(&build).map(|process| (process, step))
        }
    };
    match step {
        Ok((process, step)) => {
            let recording = Recording {
                profile,
                root,
                folder,
                step,
                is_stopped: false,
            };
            recordings().insert(process, recording);
        }
        Err(error) => profiling::fail(profile, &error),
    }
}

/// The user wants no more recorded.
pub fn stop(profile: ProfileId) {
    let mut recordings = recordings();
    let mut all = recordings.iter_mut();
    let Some((process, recording)) = all.find(|(_, it)| it.profile == profile) else {
        return;
    };
    recording.is_stopped = true;
    match recording.step {
        Step::Build { .. } => process::kill(*process),
        // Its script then ends the program, and lets what looks at it write.
        Step::Record => process::close_stdin(*process),
    }
}

/// What the cargo of a build says is kept until it ends.
pub fn printed(process: ProcessId, is_stderr: bool, bytes: &[u8]) {
    if let Some(Recording {
        step: Step::Build { stderr, .. },
        ..
    }) = recordings().get_mut(&process)
        && is_stderr
    {
        stderr.extend_from_slice(bytes);
    }
}

/// A process ended: if it is the one of a profile, the next step follows.
pub fn ended(process: ProcessId, exit_code: Option<i32>) {
    let Some(recording) = recordings().remove(&process) else {
        return;
    };
    let profile = recording.profile;
    if let Err(error) = go_on(recording, exit_code) {
        profiling::fail(profile, &error);
    }
}

fn go_on(recording: Recording, exit_code: Option<i32>) -> Result<(), String> {
    let Recording {
        profile,
        root,
        folder,
        step,
        is_stopped,
    } = recording;
    let Step::Build { record, stderr } = step else {
        if exit_code == Some(NO_SAMPLE) {
            return Err("Programs are recorded with macOS's sample, which is not there.".into());
        }
        tell(profile, &folder)?;
        profiling::finish(profile);
        return Ok(());
    };
    if is_stopped {
        return Err("It was stopped before the program was built.".into());
    }
    if exit_code != Some(0) {
        let why = why_not_built(&String::from_utf8_lossy(&stderr), &root);
        return Err(format!("Cargo could not build the program: {why}"));
    }
    // What it prints is for the user.
    let process = process::spawn(&record)?;
    let recording = Recording {
        profile,
        root,
        folder,
        step: Step::Record,
        is_stopped,
    };
    recordings().insert(process, recording);
    Ok(())
}

/// Why there is no report that can be read: from the `log` of `sample`, or else the `error` of
/// reading it.
fn why_no_report(log: &str, error: &str) -> String {
    if log.contains("no longer appears to be running") {
        return "The program ended before anything of it was recorded.".into();
    }
    let said = log.lines().rfind(|line| !line.trim().is_empty());
    // It says so when it wrote one.
    let said = said.filter(|line| !line.contains("written to"));
    format!("Nothing was recorded: {}", said.unwrap_or(error))
}

/// Tells the IDE what is in the report of the profile.
fn tell(profile: ProfileId, folder: &str) -> Result<(), String> {
    let report = files::read_file(folder, "report.txt").map_err(|error| {
        let log = files::read_file(folder, "log.txt").unwrap_or_default();
        why_no_report(&String::from_utf8_lossy(&log), &error)
    })?;
    let found = sample_report::read(&String::from_utf8_lossy(&report));
    let frames = found.places.into_iter().map(|place| {
        let (file, line) = place.source.unzip();
        Frame {
            name: place.name,
            module: place.module,
            file,
            line,
        }
    });
    let first = profiling::add_frames(profile, &frames.collect::<Vec<_>>())?;
    // One is taken each millisecond, and the IDE counts in microseconds.
    let samples = found.stacks.into_iter().map(|(stack, count)| Sample {
        stack: stack.into_iter().map(|at| first + at).collect(),
        weight: count * 1000,
    });
    let samples: Vec<Sample> = samples.collect();
    for some in samples.chunks(AT_ONCE) {
        profiling::add_samples(profile, some)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    /// The arguments of the cargo that a configuration with these is recorded with.
    fn by_cargo(text: &str) -> String {
        match recorded("cargo", &args(text)).unwrap() {
            Recorded::ByCargo(args) => args.join(" "),
            Recorded::Itself => panic!("run by cargo"),
        }
    }

    #[test]
    fn a_program_is_built_as_it_is_released_with_its_lines() {
        let with = |profile: &str| {
            format!(
                "--config profile.{profile}.debug=\"line-tables-only\" \
                 --config profile.{profile}.strip=\"none\""
            )
        };
        let release = with("release");
        assert_eq!(
            by_cargo("run --package shop --bin shop"),
            format!("run --release {release} --package shop --bin shop")
        );
        // What the program is given is not cargo's, also when it looks so.
        assert_eq!(
            by_cargo("run --release -- --profile a -- b"),
            format!("run {release} --release -- --profile a -- b")
        );
        for given in [
            "run -- --release",
            "r input.txt --release",
            "run --bin a b -r",
        ] {
            let (run, rest) = given.split_once(' ').unwrap();
            assert_eq!(by_cargo(given), format!("{run} --release {release} {rest}"));
        }
        // A profile that is asked for is the one that is built.
        assert_eq!(
            by_cargo("+nightly run --profile bench"),
            format!("+nightly run {} --profile bench", with("bench"))
        );
        assert_eq!(
            by_cargo("run --features a --profile=dev"),
            format!("run {} --features a --profile=dev", with("dev"))
        );
        // A value that is missing is for cargo to say.
        assert_eq!(
            by_cargo("run --bin"),
            format!("run --release {release} --bin")
        );
    }

    #[test]
    fn what_is_no_program_is_not_recorded() {
        for wrong in ["check --workspace", "test run", "build --bin run"] {
            assert!(recorded("cargo", &args(wrong)).is_err(), "{wrong}");
        }
        let with_runner = "run --config target.x.runner=\"env\"";
        assert!(recorded("cargo", &args(with_runner)).is_err());
        assert_eq!(recorded("bin/shop", &args("-a")), Ok(Recorded::Itself));
    }

    #[test]
    fn a_failure_says_what_went_wrong() {
        let compiler = "   Compiling shop v0.1.0 (/ws)\nwarning: unused\n --> src/a.rs:1:1\n\n\
            error[E0308]: mismatched types\n  --> /ws/src/main.rs:3:5\n   |\n\n\
            error: could not compile `shop` (bin \"shop\") due to 1 previous error\n";
        let why = why_not_built(compiler, "/ws");
        assert_eq!(why, "error[E0308]: mismatched types (src/main.rs:3:5)");
        let cargo = "error: no bin target named `shop`\n";
        assert_eq!(why_not_built(cargo, "/ws"), "no bin target named `shop`");

        let ended = "sample[1]: sample cannot examine process 2 because it no longer appears to \
                     be running.\n";
        assert!(why_no_report(ended, "no file").contains("ended before"));
        let refused = "sample[1]: try running with `sudo`.\n\n";
        assert!(why_no_report(refused, "no file").ends_with("with `sudo`."));
        let too_large = why_no_report(
            "Sample analysis of process 2 written to file r\n",
            "too large",
        );
        assert!(too_large.ends_with("too large"));
    }

    /// The script itself, where it can be run: a program that ends, one that is stopped by the
    /// end of the script's input, with what it leaves behind, and one that is not there.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_script_leaves_a_report_when_the_program_ends_or_is_stopped() {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        let parent = std::env::temp_dir().join(format!("xmide-rust-record-{}", std::process::id()));
        // What was found, once nobody has the output of the script: so the IDE sees it end.
        let record = |name: &str, program: &[&str], stopped: Option<Duration>| {
            let folder = parent.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let start = SpawnOptions {
                program: program[0].into(),
                args: program[1..].iter().map(|it| (*it).to_owned()).collect(),
                cwd: None,
                env: Vec::new(),
            };
            let options = record_options(folder.to_str().unwrap(), start);
            let mut script = Command::new(options.program)
                .args(options.args)
                .envs(options.env)
                // As the IDE does.
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let input = script.stdin.take();
            if let Some(after) = stopped {
                std::thread::sleep(after);
                drop(input);
            }
            let output = script.wait_with_output().unwrap();
            assert_ne!(output.status.code(), Some(NO_SAMPLE));
            let report = std::fs::read(folder.join("report.txt")).unwrap_or_default();
            sample_report::read(&String::from_utf8_lossy(&report))
        };
        // Busy in the shell, for as long as it takes or for ever, with a child that asks not
        // to be ended.
        let count = |to: &str| format!("i=0; while [ $i -lt {to} ]; do i=$((i+1)); done");
        let start = Instant::now();
        let child = "(trap '' TERM; sleep 60; sleep 60) & ";
        let some = format!("{child}{}", count("1500000"));
        let found = record("ends", &["sh", "-c", &some], None);
        assert!(!found.stacks.is_empty());
        let for_ever = format!("{child}{}", count("999999999999"));
        let after = Some(Duration::from_secs(1));
        let found = record("stopped", &["sh", "-c", &for_ever], after);
        assert!(!found.stacks.is_empty());
        let found = record("missing", &["/no/such/program"], None);
        assert!(found.stacks.is_empty());
        assert!(start.elapsed() < Duration::from_secs(40));
        std::fs::remove_dir_all(&parent).unwrap();
    }

    /// The two steps of a `cargo run`, with the cargo that runs this test: the program has what
    /// cargo gives it, whatever the project says of its runner, and nothing of ours.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_that_cargo_runs_is_recorded_with_what_cargo_gives_it() {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let name = format!("xmide-rust-cargo-{}", std::process::id());
        let parent = std::env::temp_dir().join(name);
        let (project, folder) = (parent.join("a shop"), parent.join("its report"));
        for folder in [&folder, &project.join("src/bin"), &project.join(".cargo")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // Two programs: cargo knows which one is run, and what is its argument.
        let manifest = "[package]\nname = \"shop\"\nversion = \"1.2.3\"\nedition = \"2024\"\n\
                        default-run = \"shop\"\n[workspace]\n";
        std::fs::write(project.join("Cargo.toml"), manifest).unwrap();
        let config = "[env]\nSHOP = \"open\"\n[term]\nverbose = true\n\
                      [target.'cfg(unix)']\nrunner = \"no-such-runner\"\n";
        std::fs::write(project.join(".cargo/config.toml"), config).unwrap();
        std::fs::write(project.join("src/bin/other.rs"), "fn main() {}").unwrap();
        let program = r#"
            fn main() {
                for name in ["CARGO_MANIFEST_DIR", "CARGO_PKG_VERSION", "SHOP", "OWN"] {
                    println!("{name}={}", std::env::var(name).unwrap_or_default());
                }
                println!("{:?}", std::env::args().skip(1).collect::<Vec<_>>());
                for (name, _) in std::env::vars() {
                    if name.starts_with("XMIDE_") || name.ends_with("_RUNNER") {
                        println!("left {name}");
                    }
                }
                let start = std::time::Instant::now();
                while start.elapsed().as_millis() < 700 {
                    std::hint::spin_loop();
                }
            }
        "#;
        std::fs::write(project.join("src/main.rs"), program).unwrap();

        let Ok(Recorded::ByCargo(args)) = recorded("cargo", &args("run in.txt --release")) else {
            panic!("cargo runs it");
        };
        let cargo = SpawnOptions {
            program: std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()),
            args,
            cwd: Some(project.to_str().unwrap().into()),
            env: vec![("OWN".into(), "yes".into())],
        };
        let run = |options: SpawnOptions| {
            let child = Command::new(options.program)
                .args(options.args)
                .envs(options.env)
                .env_remove("CARGO_TARGET_DIR")
                .current_dir(options.cwd.unwrap())
                // As the IDE does: the script ends its group.
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let mut child = child.unwrap();
            // Its input stays open: the end of it is that the user wants no more.
            let input = child.stdin.take();
            let output = child.wait_with_output().unwrap();
            drop(input);
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            (text(&output.stdout), text(&output.stderr), output.status)
        };
        let (build, record) = cargo_options(folder.to_str().unwrap(), cargo);
        // Built, and not run.
        let (printed, said, status) = run(build);
        assert!(status.success() && printed.is_empty(), "{printed}{said}");
        assert!(!folder.join("report.txt").exists());
        let (printed, said, _) = run(record);
        let real = project.canonicalize().unwrap();
        let expected = format!(
            "CARGO_MANIFEST_DIR={}\nCARGO_PKG_VERSION=1.2.3\nSHOP=open\nOWN=yes\n\
             [\"in.txt\", \"--release\"]\n",
            real.display()
        );
        assert_eq!((printed, said.as_str()), (expected, ""));
        let report = std::fs::read(folder.join("report.txt")).unwrap();
        let found = sample_report::read(&String::from_utf8_lossy(&report));
        let ours = found.places.iter().any(|place| {
            let source = place.source.as_ref();
            source.is_some_and(|(file, _)| file.ends_with("src/main.rs"))
        });
        assert!(ours && !found.stacks.is_empty());
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
