//! Debugging one test: cargo builds the program it is in, and says which that is. Nothing
//! here calls the IDE.
//!
//! The program of a crate's tests has a name that only cargo knows, with a hash in it. It
//! says it when it has built it, in a line of its JSON, with the crate's `Cargo.toml`: the
//! folder cargo itself runs the tests of that crate in.

use serde::Deserialize;

use crate::cargo;
use crate::test_output::Lines;

/// The build of the program a test is in, and what it says.
pub struct Build {
    /// The id of the test's target, as `cargo::TestTarget::id`.
    target: String,
    /// The test in it, as the program knows it: `cart::tests::adds`.
    name: String,
    stdout: Lines,
    stderr: Lines,
    found: Option<Program>,
}

/// What to debug for a test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub file: String,
    /// Only that test, and what it prints as it prints it.
    pub args: Vec<String>,
    /// The folder of its crate.
    pub cwd: String,
}

impl Build {
    /// The arguments for cargo to build, without running it, the program of the test with
    /// the id `test`, and what reads what that prints. `None` if the id is not of a single
    /// test. (See `test_items.rs` for what is in an id.)
    pub fn of(test: &str) -> Option<(Vec<String>, Self)> {
        let [package, kind, target, name] = test.splitn(4, '/').collect::<Vec<_>>()[..] else {
            return None;
        };
        let flag = format!("--{kind}");
        let mut args = vec![
            "test",
            "--no-run",
            "--color",
            "never",
            // What was built goes to one output for programs to read, and errors to the other.
            "--message-format",
            "json-render-diagnostics",
            "--package",
            package,
            &flag,
        ];
        if kind != "lib" {
            args.push(target);
        }
        let build = Self {
            target: format!("{package}/{kind}/{target}"),
            name: name.to_owned(),
            stdout: Lines::default(),
            stderr: Lines::default(),
            found: None,
        };
        Some((args.into_iter().map(str::to_owned).collect(), build))
    }

    /// Cargo printed something: what of it is for the user to read.
    pub fn printed(&mut self, is_stderr: bool, bytes: &[u8]) -> String {
        if is_stderr {
            let lines = self.stderr.add(bytes);
            return lines.into_iter().map(|line| line + "\n").collect();
        }
        for line in self.stdout.add(bytes) {
            self.read(&line);
        }
        String::new()
    }

    /// A line of cargo's JSON: the program, if it is the one of the test's target.
    fn read(&mut self, line: &str) {
        #[derive(Deserialize)]
        struct Artifact {
            manifest_path: String,
        }
        let Some((target, file)) = cargo::test_executable(line) else {
            return;
        };
        let artifact = serde_json::from_str::<Artifact>(line).ok();
        let manifest = artifact.map(|it| it.manifest_path).unwrap_or_default();
        let cwd = manifest
            .rsplit_once(['/', '\\'])
            .map_or("", |(folder, _)| folder);
        if target == self.target && !cwd.is_empty() {
            self.found = Some(Program {
                file,
                args: vec!["--exact".into(), self.name.clone(), "--nocapture".into()],
                cwd: cwd.to_owned(),
            });
        }
    }

    /// Cargo ended: the program to debug.
    ///
    /// # Errors
    /// If it was not built, for the user.
    pub fn ended(mut self, exit_code: Option<i32>) -> Result<Program, String> {
        // The last line may have no end.
        self.printed(false, b"\n");
        let built = self.found.take().filter(|_| exit_code == Some(0));
        built.ok_or_else(|| format!("{} was not built, so it is not debugged", self.name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What cargo prints of something it built.
    fn artifact(target: &str, kind: &str, is_test: bool, file: Option<&str>) -> String {
        let file = file.map_or("null".to_owned(), |file| format!("\"{file}\""));
        format!(
            r#"{{"reason": "compiler-artifact", "package_id": "path+file:///ws/shop#0.1.0",
            "manifest_path": "/ws/shop/Cargo.toml",
            "target": {{"kind": ["{kind}"], "name": "{target}"}},
            "profile": {{"test": {is_test}}}, "executable": {file}}}"#
        )
        .replace('\n', " ")
            + "\n"
    }

    #[test]
    fn the_program_of_a_test_is_built_alone_and_found_in_what_cargo_says() {
        let (args, mut build) = Build::of("shop/lib/shop/cart::tests::adds").unwrap();
        assert_eq!(
            args.join(" "),
            "test --no-run --color never --message-format json-render-diagnostics \
             --package shop --lib"
        );
        // What cargo says to people is passed on by lines, cut anywhere.
        assert_eq!(build.printed(true, b"   Compiling sh"), "");
        assert_eq!(
            build.printed(true, b"op v0.1.0\n"),
            "   Compiling shop v0.1.0\n"
        );
        // Not the library itself, nor the tests of another target.
        let lines = [
            artifact("shop", "lib", false, None),
            artifact("buy", "test", true, Some("/ws/target/debug/deps/buy-1f")),
            artifact("shop", "lib", true, Some("/ws/target/debug/deps/shop-9a")),
        ];
        let lines = lines.concat();
        let (first, rest) = lines.split_at(100);
        assert_eq!(build.printed(false, first.as_bytes()), "");
        assert_eq!(build.printed(false, rest.as_bytes()), "");
        let program = Program {
            file: "/ws/target/debug/deps/shop-9a".into(),
            args: vec![
                "--exact".into(),
                "cart::tests::adds".into(),
                "--nocapture".into(),
            ],
            cwd: "/ws/shop".into(),
        };
        assert_eq!(build.ended(Some(0)), Ok(program));

        // Another kind of target is named.
        let (args, _) = Build::of("shop/test/buy/pays").unwrap();
        assert!(args.join(" ").ends_with("--package shop --test buy"));
    }

    #[test]
    fn a_test_that_is_not_built_is_not_debugged() {
        // It does not compile: cargo fails, whatever it built before.
        let (_, mut build) = Build::of("shop/lib/shop/top").unwrap();
        build.printed(
            false,
            artifact("shop", "lib", true, Some("/t/shop-9a")).as_bytes(),
        );
        let refusal = Err("top was not built, so it is not debugged".to_owned());
        assert_eq!(build.ended(Some(101)), refusal);
        // Cargo did not say what it built, or was stopped.
        let (_, build) = Build::of("shop/lib/shop/top").unwrap();
        assert!(build.ended(Some(0)).is_err());
        // A group is not a test.
        assert!(Build::of("shop/lib/shop").is_none());
        assert!(Build::of("shop").is_none());
    }
}
