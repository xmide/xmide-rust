//! Profiles of the programs of a workspace (decision-92 of the IDE): cargo builds one as it is
//! released, with the lines of its source, and it runs with macOS's `sample` looking at it (see
//! `record.sh`), whose report is told to the IDE.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde::Deserialize;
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
    /// Cargo builds the program, which is then started so.
    Build {
        start: SpawnOptions,
        stdout: Vec<u8>,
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

/// What is recorded of a configuration that runs `program` with `args`.
#[derive(Debug, PartialEq, Eq)]
enum Recorded {
    /// The program that cargo builds with `build`, with the arguments `args`.
    Built {
        build: Vec<String>,
        args: Vec<String>,
    },
    /// What the configuration says: some other program of the user's.
    Itself,
}

/// What to build and run for a configuration, or why it is not recorded.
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
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut build: Vec<String> = args[..end].to_vec();
    build[run] = "build".into();
    let profile = build_profile(&build[run..]);
    if profile.is_none() {
        build.push("--release".into());
    }
    let profile = profile.unwrap_or_else(|| "release".into());
    // Its lines, whatever the project says, and nothing taken out of it.
    for setting in ["debug=\"line-tables-only\"", "strip=\"none\""] {
        let setting = format!("profile.{profile}.{setting}");
        build.extend(["--config".into(), setting]);
    }
    // The program it leaves is said there, and what is wrong is printed as always.
    build.extend(["--message-format".into(), "json-render-diagnostics".into()]);
    let args = args.get(end + 1..).unwrap_or_default().to_vec();
    Ok(Recorded::Built { build, args })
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

/// The program a build left, from what it printed.
fn built_program(stdout: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Artifact {
        executable: Option<String>,
    }
    let artifacts = stdout.lines();
    let artifacts = artifacts.filter_map(|line| serde_json::from_str::<Artifact>(line).ok());
    let mut programs: Vec<String> = artifacts.filter_map(|it| it.executable).collect();
    match programs.len() {
        0 => Err("Cargo built no program.".into()),
        1 => Ok(programs.remove(0)),
        _ => {
            Err("Cargo built several programs: say which in the configuration, with --bin.".into())
        }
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

/// How `program` is run to be recorded, with its files in `folder`.
fn record_options(
    folder: &str,
    program: String,
    args: Vec<String>,
    start: SpawnOptions,
) -> SpawnOptions {
    let script = ["-c", RECORD, "record", folder].map(str::to_owned);
    let args = script.into_iter().chain([program]).chain(args).collect();
    SpawnOptions {
        program: "sh".into(),
        args,
        ..start
    }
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
    let options = |program: String, args: Vec<String>| SpawnOptions {
        program,
        args,
        cwd: Some(configuration.cwd.clone().unwrap_or_else(|| root.clone())),
        env: configuration.env.clone(),
    };
    let step = match recorded {
        Recorded::Itself => {
            let start = options(String::new(), Vec::new());
            let (program, args) = (configuration.program.clone(), configuration.args.clone());
            let start = record_options(&folder, program, args, start);
            process::spawn(&start).map(|process| (process, Step::Record))
        }
        Recorded::Built { build, args } => {
            let step = Step::Build {
                start: options(String::new(), args),
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            let cargo = options(configuration.program.clone(), build);
            process::spawn_background(&cargo).map(|process| (process, step))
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

/// What the cargo of a build prints is kept until it ends.
pub fn printed(process: ProcessId, is_stderr: bool, bytes: &[u8]) {
    if let Some(Recording {
        step: Step::Build { stdout, stderr, .. },
        ..
    }) = recordings().get_mut(&process)
    {
        match is_stderr {
            true => stderr.extend_from_slice(bytes),
            false => stdout.extend_from_slice(bytes),
        }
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
    let Step::Build {
        start,
        stdout,
        stderr,
    } = step
    else {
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
    let program = built_program(&String::from_utf8_lossy(&stdout))?;
    let args = start.args.clone();
    let options = record_options(&folder, program, args, start);
    // What it prints is for the user.
    let process = process::spawn(&options)?;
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

    /// How a cargo with these arguments is built, and what its program is given.
    fn built(text: &str) -> (String, String) {
        match recorded("cargo", &args(text)).unwrap() {
            Recorded::Built { build, args } => (build.join(" "), args.join(" ")),
            Recorded::Itself => panic!("built by cargo"),
        }
    }

    #[test]
    fn a_program_is_built_as_it_is_released_with_its_lines() {
        let end = |profile: &str| {
            format!(
                "--config profile.{profile}.debug=\"line-tables-only\" \
                 --config profile.{profile}.strip=\"none\" \
                 --message-format json-render-diagnostics"
            )
        };
        let release = end("release");
        let (build, given) = built("run --package shop --bin shop");
        let expected = format!("build --package shop --bin shop --release {release}");
        assert_eq!((build, given), (expected, String::new()));

        // What the program is given is not cargo's, also when it looks so.
        let (build, given) = built("run --release -- --profile a -- b");
        assert_eq!(build, format!("build --release {release}"));
        assert_eq!(given, "--profile a -- b");

        // A profile that is asked for is the one that is built.
        let (build, _) = built("+nightly run --profile bench");
        assert_eq!(
            build,
            format!("+nightly build --profile bench {}", end("bench"))
        );
        let (build, _) = built("run --profile=dev");
        assert_eq!(build, format!("build --profile=dev {}", end("dev")));
    }

    #[test]
    fn what_is_no_program_is_not_recorded() {
        for wrong in ["check --workspace", "test run", "build --bin run"] {
            assert!(recorded("cargo", &args(wrong)).is_err(), "{wrong}");
        }
        assert_eq!(recorded("bin/shop", &args("-a")), Ok(Recorded::Itself));
    }

    #[test]
    fn the_program_is_where_cargo_says_that_it_left_it() {
        let library = r#"{"reason":"compiler-artifact","executable":null}"#;
        let shop = r#"{"reason":"compiler-artifact","executable":"/ws/target/release/shop"}"#;
        let end = r#"{"reason":"build-finished","success":true}"#;
        let said = [library, shop, end].join("\n");
        assert_eq!(built_program(&said).unwrap(), "/ws/target/release/shop");
        assert!(built_program(end).unwrap_err().contains("no program"));
        let two = [shop, shop].join("\n");
        assert!(built_program(&two).unwrap_err().contains("--bin"));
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
                program: String::new(),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
            };
            let given = program[1..].iter().map(|it| (*it).to_owned()).collect();
            let folder_name = folder.to_str().unwrap();
            let options = record_options(folder_name, program[0].into(), given, start);
            let mut script = Command::new(options.program)
                .args(options.args)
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
}
