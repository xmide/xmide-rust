//! The commands rust-analyzer leaves to its client, which its lenses name: running or
//! debugging what is under a "Run" or a "Debug", and listing the places a count of
//! references or implementations stands for. Nothing here calls the IDE: `lib.rs` answers
//! it with what these say.
//!
//! What rust-analyzer wants run is a cargo command. Here it is told as what the plugin
//! already gave the IDE: a test or a group of tests of the Tests panel, by its id, or the
//! run configuration of a binary or an example. So a lens runs the same thing, in the same
//! place, as the panel does.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

/// The commands of rust-analyzer the plugin runs, as the manifest lists them.
pub const RUN: &str = "rust-analyzer.runSingle";
pub const DEBUG: &str = "rust-analyzer.debugSingle";
pub const SHOW_REFERENCES: &str = "rust-analyzer.showReferences";

/// What a command asks for, in the IDE's terms.
#[derive(Debug, PartialEq, Eq)]
pub enum Wanted {
    /// A test, or all those of a module or a target, by its id in the Tests panel.
    RunTests(String),
    DebugTest(String),
    /// A run configuration, by its id.
    Run(String),
    Debug(String),
    /// Places to list: what they are the places of, and the places as JSON.
    Places(String, String),
}

/// What rust-analyzer wants run: a cargo command.
#[derive(Deserialize)]
struct Runnable {
    kind: String,
    args: RunnableArgs,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunnableArgs {
    #[serde(default)]
    cargo_args: Vec<String>,
    /// What the program built is given: for tests, which to run.
    #[serde(default)]
    executable_args: Vec<String>,
}

/// What the cargo command of a runnable is about.
#[derive(Default)]
struct Target<'a> {
    package: Option<&'a str>,
    /// `lib`, `bin`, `test`, `example` or `bench`, with its name unless it is the library.
    kind: Option<(&'static str, Option<&'a str>)>,
    is_doc: bool,
}

impl<'a> Target<'a> {
    fn read(cargo_args: &'a [String]) -> Self {
        let mut target = Self::default();
        let mut args = cargo_args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            match arg {
                "--package" | "-p" => target.package = args.next(),
                "--lib" => target.kind = Some(("lib", None)),
                "--doc" => target.is_doc = true,
                "--bin" => target.kind = Some(("bin", args.next())),
                "--test" => target.kind = Some(("test", args.next())),
                "--example" => target.kind = Some(("example", args.next())),
                "--bench" => target.kind = Some(("bench", args.next())),
                _ => {}
            }
        }
        target
    }
}

/// What the command `command` of rust-analyzer asks for, given with `arguments`, a JSON
/// array as text. `tests` are the ids of the tests of the workspace, as the IDE has them.
/// An error is a message for the user.
pub fn read(command: &str, arguments: &str, tests: &BTreeSet<String>) -> Result<Wanted, String> {
    let odd = || "rust-analyzer gave this in a way the Rust plugin does not read.".to_owned();
    let mut arguments: Vec<Value> = serde_json::from_str(arguments).map_err(|_| odd())?;
    if command == SHOW_REFERENCES {
        // The file, the place in it, and the places found.
        let [_, position, places] = &arguments[..] else {
            return Err(odd());
        };
        let line = position["line"].as_u64().ok_or_else(odd)?;
        let title = format!("the symbol at line {}", line + 1);
        return Ok(Wanted::Places(title, places.to_string()));
    }
    let debug = match command {
        RUN => false,
        DEBUG => true,
        _ => return Err(format!("The Rust plugin does not run {command}.")),
    };
    let runnable = arguments.drain(..).next().ok_or_else(odd)?;
    let runnable: Runnable = serde_json::from_value(runnable).map_err(|_| odd())?;
    let target = Target::read(&runnable.args.cargo_args);
    let subcommand = runnable.args.cargo_args.first().map(String::as_str);
    let (Some(package), "cargo") = (target.package, runnable.kind.as_str()) else {
        return Err("Only what cargo runs in a package can be run from here.".into());
    };
    match (subcommand, target.kind) {
        (Some("run"), Some((kind @ ("bin" | "example"), Some(name)))) => {
            let id = format!("{kind}:{package}/{name}");
            Ok(if debug {
                Wanted::Debug(id)
            } else {
                Wanted::Run(id)
            })
        }
        (Some("test"), Some((kind, name))) if !target.is_doc => {
            let args = &runnable.args.executable_args;
            // What is not an option is the test, or the module, by its path in the crate.
            let path = args.iter().find(|arg| !arg.starts_with('-'));
            let path = path.map_or("", |path| path.trim_end_matches("::"));
            let is_single = args.iter().any(|arg| arg == "--exact");
            let id = test_id(tests, package, kind, name, path, is_single);
            let id = id.ok_or("These tests are not in the Tests panel yet.")?;
            match (debug, is_single) {
                (false, _) => Ok(Wanted::RunTests(id)),
                (true, true) => Ok(Wanted::DebugTest(id)),
                (true, false) => Err("One test at a time can be debugged.".into()),
            }
        }
        _ => Err("Only tests, binaries and examples can be run from here.".into()),
    }
}

/// The id in the Tests panel of the test at `path` of a target, or of the module there (the
/// whole target, for no path), if `tests` has it or something in it. The library of a
/// package is named by cargo, not by rust-analyzer: it is the target that has such tests.
fn test_id(
    tests: &BTreeSet<String>,
    package: &str,
    kind: &str,
    name: Option<&str>,
    path: &str,
    is_single: bool,
) -> Option<String> {
    let of_kind = format!("{package}/{kind}/");
    tests.iter().find_map(|test| {
        let (target, test_path) = test.strip_prefix(&of_kind)?.split_once('/')?;
        if name.is_some_and(|name| name != target) {
            return None;
        }
        let inside = test_path.strip_prefix(path);
        let is_it = match is_single {
            true => test_path == path,
            false => path.is_empty() || inside.is_some_and(|rest| rest.starts_with("::")),
        };
        let id = match path {
            "" => format!("{of_kind}{target}"),
            path => format!("{of_kind}{target}/{path}"),
        };
        is_it.then_some(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tests() -> BTreeSet<String> {
        let ids = [
            "shop/lib/shop_lib/cart::tests::adds",
            "shop/lib/shop_lib/cart::tests::removes",
            "shop/lib/shop_lib/top",
            "shop/bin/shop/tests::starts",
            "shop/test/api/lists",
            "till/lib/till/sums",
        ];
        ids.into_iter().map(str::to_owned).collect()
    }

    fn runnable(cargo: &[&str], executable: &[&str]) -> String {
        let args = serde_json::json!({
            "workspaceRoot": "/ws", "cwd": "/ws/shop",
            "cargoArgs": cargo, "executableArgs": executable,
        });
        let runnable = serde_json::json!({"label": "it", "kind": "cargo", "args": args});
        serde_json::json!([runnable]).to_string()
    }

    #[test]
    fn a_runnable_of_tests_is_a_test_or_a_group_of_the_tests_panel() {
        let read = |command, cargo: &[&str], executable: &[&str]| {
            read(command, &runnable(cargo, executable), &tests())
        };
        let lib = ["test", "--package", "shop", "--lib"];
        let one = ["cart::tests::adds", "--exact", "--show-output"];
        let id = "shop/lib/shop_lib/cart::tests::adds".to_owned();
        assert_eq!(read(RUN, &lib, &one), Ok(Wanted::RunTests(id.clone())));
        assert_eq!(read(DEBUG, &lib, &one), Ok(Wanted::DebugTest(id)));
        // A module, written with or without what follows it; and the whole target.
        let module = Ok(Wanted::RunTests("shop/lib/shop_lib/cart::tests".to_owned()));
        assert_eq!(read(RUN, &lib, &["cart::tests::", "--show-output"]), module);
        assert_eq!(read(RUN, &lib, &["cart::tests"]), module);
        let whole = Ok(Wanted::RunTests("shop/lib/shop_lib".to_owned()));
        assert_eq!(read(RUN, &lib, &[]), whole);
        let several = Err("One test at a time can be debugged.".to_owned());
        assert_eq!(read(DEBUG, &lib, &["cart::tests"]), several);
        // The start of another name is not a module.
        let unknown = Err("These tests are not in the Tests panel yet.".to_owned());
        assert_eq!(read(RUN, &lib, &["cart::test"]), unknown);
        assert_eq!(read(RUN, &lib, &["cart::tests::add", "--exact"]), unknown);

        // A target with a name is that one, of that package.
        let bin = ["test", "--package", "shop", "--bin", "shop"];
        let starts = Ok(Wanted::RunTests("shop/bin/shop/tests::starts".to_owned()));
        assert_eq!(read(RUN, &bin, &["tests::starts", "--exact"]), starts);
        let api = ["test", "--package", "shop", "--test", "api"];
        let lists = Ok(Wanted::DebugTest("shop/test/api/lists".to_owned()));
        assert_eq!(read(DEBUG, &api, &["lists", "--exact"]), lists);
        let other = ["test", "--package", "shop", "--test", "other"];
        assert_eq!(read(RUN, &other, &["lists", "--exact"]), unknown);
        let till = ["test", "-p", "till", "--lib"];
        let sums = Ok(Wanted::RunTests("till/lib/till/sums".to_owned()));
        assert_eq!(read(RUN, &till, &["sums", "--exact"]), sums);

        // The tests in comments are not in the panel.
        let doc = ["test", "--doc", "--package", "shop"];
        let not_these = Err("Only tests, binaries and examples can be run from here.".to_owned());
        assert_eq!(read(RUN, &doc, &["cart::add"]), not_these);
    }

    #[test]
    fn a_runnable_of_a_program_is_its_run_configuration() {
        let read = |command, cargo: &[&str]| read(command, &runnable(cargo, &[]), &tests());
        let bin = ["run", "--package", "shop", "--bin", "shop"];
        assert_eq!(read(RUN, &bin), Ok(Wanted::Run("bin:shop/shop".to_owned())));
        assert_eq!(
            read(DEBUG, &bin),
            Ok(Wanted::Debug("bin:shop/shop".to_owned()))
        );
        let example = ["run", "--package", "shop", "--example", "demo"];
        let id = "example:shop/demo".to_owned();
        assert_eq!(read(RUN, &example), Ok(Wanted::Run(id)));
        let not_these = Err("Only tests, binaries and examples can be run from here.".to_owned());
        assert_eq!(
            read(RUN, &["bench", "--package", "shop", "--bench", "b"]),
            not_these
        );
        let no_package = Err("Only what cargo runs in a package can be run from here.".to_owned());
        assert_eq!(read(RUN, &["run", "--bin", "shop"]), no_package);
    }

    #[test]
    fn the_places_of_a_count_are_passed_on_as_they_came() {
        let place = serde_json::json!({"uri": "file:///ws/a.rs", "range": {}});
        let arguments =
            serde_json::json!(["file:///ws/a.rs", {"line": 4, "character": 7}, [place]]);
        let places = serde_json::json!([place]).to_string();
        let wanted = Wanted::Places("the symbol at line 5".to_owned(), places);
        assert_eq!(
            read(SHOW_REFERENCES, &arguments.to_string(), &tests()),
            Ok(wanted)
        );

        let odd = Err("rust-analyzer gave this in a way the Rust plugin does not read.".to_owned());
        assert_eq!(read(SHOW_REFERENCES, "[1]", &tests()), odd);
        assert_eq!(read(RUN, "[]", &tests()), odd);
        assert_eq!(read(RUN, "{", &tests()), odd);
        let other = Err("The Rust plugin does not run rust-analyzer.other.".to_owned());
        assert_eq!(read("rust-analyzer.other", "[]", &tests()), other);
    }
}
