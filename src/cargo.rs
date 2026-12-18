//! What cargo says of a workspace.

use serde::Deserialize;

/// What cargo is asked, in the folder of the workspace: its crates and their targets.
/// Without the dependencies it neither needs the network nor touches `Cargo.lock`.
pub const METADATA_ARGS: [&str; 6] = [
    "metadata",
    "--no-deps",
    "--format-version",
    "1",
    // Not the one of a folder above, if this one has none.
    "--manifest-path",
    "Cargo.toml",
];

/// The part of what `cargo metadata` prints that is used here.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Workspace {
    /// Its folder, as cargo writes it in the paths of the targets.
    workspace_root: String,
    /// Where cargo leaves what it builds.
    target_directory: String,
    packages: Vec<Package>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    targets: Vec<Target>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Target {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    /// The features without which cargo does not build it.
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
    /// Its first file.
    src_path: String,
    /// Whether `cargo test` runs its tests.
    test: bool,
}

impl Target {
    fn is(&self, kind: &str) -> bool {
        self.kind.iter().any(|it| it == kind)
    }
}

impl Workspace {
    /// # Errors
    /// If the text is not what `cargo metadata` prints.
    pub fn parse(metadata: &str) -> Result<Self, String> {
        serde_json::from_str(metadata).map_err(|error| error.to_string())
    }

    pub fn packages(&self) -> &[Package] {
        &self.packages
    }

    /// The targets of a package whose tests `cargo test` runs, if they are in the workspace's
    /// folder.
    pub fn test_targets<'a>(&self, package: &'a Package) -> Vec<TestTarget<'a>> {
        let targets = package.targets.iter().filter(|target| target.test);
        let targets = targets.filter_map(|target| {
            let file = target.src_path.strip_prefix(&self.workspace_root)?;
            let file = file.replace('\\', "/").trim_start_matches('/').to_owned();
            Some(TestTarget {
                package: &package.name,
                kind: target_kind(&target.kind),
                name: &target.name,
                file,
            })
        });
        targets.collect()
    }
}

/// `lib`, `bin`, `test`, `example` or `bench`, for the kinds cargo gives a target.
fn target_kind(kinds: &[String]) -> &'static str {
    let known = ["bin", "test", "example", "bench"];
    let kind = known
        .into_iter()
        .find(|kind| kinds.iter().any(|it| it == kind));
    // The others are the kinds of library.
    kind.unwrap_or("lib")
}

/// The id, as [`TestTarget::id`], of the target a program with tests was built from, and the
/// name of its file: from a line of `cargo test --message-format json`. `None` if it says
/// something else.
pub fn test_program(line: &str) -> Option<(String, String)> {
    let (target, program) = test_executable(line)?;
    Some((target, file_name(&program).to_owned()))
}

/// As [`test_program`], with the whole path of the file.
pub fn test_executable(line: &str) -> Option<(String, String)> {
    #[derive(Deserialize)]
    struct Artifact {
        package_id: String,
        target: ArtifactTarget,
        profile: Profile,
        executable: Option<String>,
    }
    #[derive(Deserialize)]
    struct ArtifactTarget {
        name: String,
        kind: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Profile {
        test: bool,
    }
    let artifact: Artifact = serde_json::from_str(line).ok()?;
    let program = artifact.executable.filter(|_| artifact.profile.test)?;
    // `path+file:///folder/of/shop#0.1.0`, or `...#shop@0.1.0` if the folder has another name.
    let (place, version) = artifact.package_id.rsplit_once('#')?;
    let package = match version.split_once('@') {
        Some((name, _)) => name,
        None => file_name(place),
    };
    let target = TestTarget {
        package,
        kind: target_kind(&artifact.target.kind),
        name: &artifact.target.name,
        file: String::new(),
    };
    Some((target.id(), program))
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Something with tests that cargo builds.
pub struct TestTarget<'a> {
    package: &'a str,
    /// `lib`, `bin`, `test`, `example` or `bench`.
    kind: &'static str,
    name: &'a str,
    /// Its first file, from the root, with `/` between folders.
    pub file: String,
}

impl TestTarget<'_> {
    /// Its name among those of the workspace. That of a test in it follows, after a `/`.
    pub fn id(&self) -> String {
        format!("{}/{}/{}", self.package, self.kind, self.name)
    }

    /// What the user reads.
    pub fn label(&self) -> String {
        let kind = match self.kind {
            "lib" => "library",
            "bin" => "binary",
            "bench" => "benchmark",
            kind => kind,
        };
        format!("{} ({kind})", self.name)
    }

    /// Whether its tests are those beside the code.
    pub fn is_unit(&self) -> bool {
        matches!(self.kind, "lib" | "bin")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProgramKind {
    Binary,
    Example,
}

/// Something `cargo run` can start.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Program {
    kind: ProgramKind,
    package: String,
    name: String,
    features: Vec<String>,
}

impl Program {
    fn id(&self) -> String {
        let kind = match self.kind {
            ProgramKind::Binary => "bin",
            ProgramKind::Example => "example",
        };
        format!("{kind}:{}/{}", self.package, self.name)
    }

    /// The arguments for cargo to run it.
    fn run_args(&self) -> Vec<String> {
        let kind = match self.kind {
            ProgramKind::Binary => "--bin",
            ProgramKind::Example => "--example",
        };
        let mut args = vec!["run", "--package", &self.package, kind, &self.name];
        let features = self.features.join(",");
        if !features.is_empty() {
            args.extend(["--features", &features]);
        }
        args.into_iter().map(str::to_owned).collect()
    }

    /// The arguments for cargo to build it and no more: what `run` does first.
    fn build_args(&self) -> Vec<String> {
        let mut args = self.run_args();
        args[0] = "build".into();
        args
    }

    /// Where that build leaves it, in the folder `target` of the workspace. Not so for a
    /// workspace that builds for another machine than this one, which is not looked for.
    fn file(&self, target: &str) -> String {
        let folder = match self.kind {
            ProgramKind::Binary => "debug",
            ProgramKind::Example => "debug/examples",
        };
        format!("{target}/{folder}/{}", self.name)
    }
}

/// What is run on the whole workspace: each command and its arguments. The first two only
/// look, so they look at everything: the tests, the examples and the benchmarks too.
const COMMANDS: [(&str, &[&str]); 4] = [
    ("check", &["--workspace", "--all-targets"]),
    ("clippy", &["--workspace", "--all-targets"]),
    ("build", &["--workspace"]),
    ("test", &["--workspace"]),
];

/// An entry of the list of what can be run: cargo with `args`, in the folder of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its name among those of the workspace: the same for as long as it is the same.
    pub id: String,
    /// What the user reads.
    pub label: String,
    pub args: Vec<String>,
    /// For a program, how it is debugged.
    pub debug: Option<Debugged>,
}

/// How a program is debugged: built by cargo with `build_args`, which leaves it in `file`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Debugged {
    pub build_args: Vec<String>,
    pub file: String,
}

/// What can be run in a workspace: its binaries, so that the first is what the IDE offers to
/// run, the commands for all of it, and its examples, which may be many.
pub fn entries(workspace: &Workspace) -> Vec<Entry> {
    let programs = programs(workspace);
    let entries = programs.iter().zip(labels(&programs));
    let entries = entries.map(|(program, label)| Entry {
        id: program.id(),
        label,
        args: program.run_args(),
        debug: Some(Debugged {
            build_args: program.build_args(),
            file: program.file(&workspace.target_directory),
        }),
    });
    let mut entries: Vec<_> = entries.collect();
    let commands = COMMANDS.iter().map(|(command, options)| {
        let args = std::iter::once(command).chain(*options);
        Entry {
            id: format!("cargo:{command}"),
            label: format!("cargo {command}"),
            args: args.map(|arg| (*arg).to_owned()).collect(),
            debug: None,
        }
    });
    let binaries = programs.partition_point(|it| it.kind == ProgramKind::Binary);
    entries.splice(binaries..binaries, commands);
    entries
}

/// The binaries of the workspace, then its examples, each in cargo's order.
fn programs(workspace: &Workspace) -> Vec<Program> {
    let mut programs = Vec::new();
    for package in &workspace.packages {
        for target in &package.targets {
            let kind = match (target.is("bin"), target.is("example")) {
                (true, _) => ProgramKind::Binary,
                // An example can also be a library, which does not run.
                (_, true) if target.crate_types.iter().any(|it| it == "bin") => {
                    ProgramKind::Example
                }
                _ => continue,
            };
            programs.push(Program {
                kind,
                package: package.name.clone(),
                name: target.name.clone(),
                features: target.required_features.clone(),
            });
        }
    }
    programs.sort_by_key(|program| program.kind == ProgramKind::Example);
    programs
}

/// What the user reads for each of `programs`: its name, and its crate if another has the
/// same.
fn labels(programs: &[Program]) -> Vec<String> {
    let label = |program: &Program| {
        let same = |it: &&Program| (it.kind, &it.name) == (program.kind, &program.name);
        let name = match programs.iter().filter(same).count() {
            0 | 1 => program.name.clone(),
            _ => format!("{} of {}", program.name, program.package),
        };
        match program.kind {
            ProgramKind::Binary => name,
            ProgramKind::Example => format!("{name} (example)"),
        }
    };
    programs.iter().map(label).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A target as cargo prints it.
    fn target(name: &str, kind: &str, crate_type: &str, more: &str) -> String {
        format!(
            r#"{{"name": "{name}", "kind": ["{kind}"], "crate_types": ["{crate_type}"],
                "src_path": "/ws/{name}.rs", "test": true{more}}}"#
        )
    }

    fn package(name: &str, targets: &[String]) -> String {
        let targets = targets.join(",");
        format!(r#"{{"name": "{name}", "version": "0.1.0", "targets": [{targets}]}}"#)
    }

    fn workspace(packages: &[String]) -> Workspace {
        let packages = packages.join(",");
        let metadata = format!(
            r#"{{"packages": [{packages}], "workspace_root": "/ws",
                "target_directory": "/ws/target"}}"#
        );
        Workspace::parse(&metadata).unwrap()
    }

    #[test]
    fn the_programs_are_the_binaries_and_then_the_examples() {
        let shop = package(
            "shop",
            &[
                target("shop", "lib", "lib", ""),
                target("demo", "example", "bin", ""),
                target("plugin", "example", "cdylib", ""),
                target("cart", "test", "bin", ""),
                target("build-script-build", "custom-build", "bin", ""),
                target("shop", "bin", "bin", ""),
            ],
        );
        let features = r#", "required-features": ["cli", "color"]"#;
        let tools = package("tools", &[target("import", "bin", "bin", features)]);
        let (shop_again, tools_again) = (shop.clone(), tools.clone());
        let programs = programs(&workspace(&[shop, tools]));

        let ids: Vec<_> = programs.iter().map(Program::id).collect();
        assert_eq!(
            ids,
            ["bin:shop/shop", "bin:tools/import", "example:shop/demo"]
        );
        let args: Vec<_> = programs.iter().map(|it| it.run_args().join(" ")).collect();
        assert_eq!(
            args,
            [
                "run --package shop --bin shop",
                "run --package tools --bin import --features cli,color",
                "run --package shop --example demo",
            ]
        );

        // Debugged, each is built alone, and is where cargo leaves it.
        let entries = entries(&workspace(&[shop_again, tools_again]));
        let debugged = entries.iter().filter_map(|it| it.debug.as_ref());
        let debugged: Vec<_> = debugged
            .map(|it| (it.build_args.join(" "), it.file.as_str()))
            .collect();
        assert_eq!(
            debugged,
            [
                (
                    "build --package shop --bin shop".into(),
                    "/ws/target/debug/shop"
                ),
                (
                    "build --package tools --bin import --features cli,color".into(),
                    "/ws/target/debug/import"
                ),
                (
                    "build --package shop --example demo".into(),
                    "/ws/target/debug/examples/demo"
                ),
            ]
        );
        // The commands for all of it are not programs.
        assert_eq!(entries.iter().filter(|it| it.debug.is_none()).count(), 4);
    }

    #[test]
    fn a_label_has_the_crate_only_when_the_name_is_not_enough() {
        let targets = [
            target("main", "bin", "bin", ""),
            target("shop", "bin", "bin", ""),
            target("shop", "example", "bin", ""),
        ];
        let other = package("b", &targets[..1]);
        let programs = programs(&workspace(&[package("a", &targets), other]));
        assert_eq!(
            labels(&programs),
            ["main of a", "shop", "main of b", "shop (example)"]
        );
    }

    #[test]
    fn the_commands_are_between_the_binaries_and_the_examples() {
        let targets = [
            target("shop", "bin", "bin", ""),
            target("demo", "example", "bin", ""),
        ];
        let shop = workspace(&[package("shop", &targets)]);
        let shown = |entries: Vec<Entry>| {
            let shown = entries.into_iter().map(|it| (it.id, it.label));
            shown.unzip::<_, _, Vec<_>, Vec<_>>()
        };
        let (ids, labels) = shown(entries(&shop));
        assert_eq!(
            labels,
            [
                "shop",
                "cargo check",
                "cargo clippy",
                "cargo build",
                "cargo test",
                "demo (example)",
            ]
        );
        assert_eq!(ids[0], "bin:shop/shop");
        assert_eq!(ids[1], "cargo:check");
        assert_eq!(ids[5], "example:shop/demo");

        // With only libraries there are still the commands, each for the whole workspace.
        let args = entries(&workspace(&[]))
            .into_iter()
            .map(|it| it.args.join(" "));
        assert_eq!(
            args.collect::<Vec<_>>(),
            [
                "check --workspace --all-targets",
                "clippy --workspace --all-targets",
                "build --workspace",
                "test --workspace",
            ]
        );
    }

    #[test]
    fn a_program_with_tests_is_told_by_its_file() {
        let line = |id: &str, test: bool, program: &str| {
            format!(
                r#"{{"reason": "compiler-artifact", "package_id": "path+file:///ws/{id}",
                    "target": {{"kind": ["rlib"], "name": "shop"}},
                    "profile": {{"test": {test}}}, "executable": {program}}}"#
            )
        };
        let program = r#""/ws/target/debug/deps/shop-12ab""#;
        let found = Some(("shop/lib/shop".to_owned(), "shop-12ab".to_owned()));
        assert_eq!(test_program(&line("shop#0.1.0", true, program)), found);
        assert_eq!(
            test_program(&line("folder#shop@0.1.0", true, program)),
            found
        );
        assert_eq!(test_program(&line("shop#0.1.0", false, program)), None);
        assert_eq!(test_program(&line("shop#0.1.0", true, "null")), None);
        assert_eq!(test_program(r#"{"reason": "build-finished"}"#), None);
    }

    #[test]
    fn what_is_not_metadata_is_an_error() {
        assert!(Workspace::parse("").is_err());
        assert!(Workspace::parse("{}").is_err());
    }

    #[test]
    fn the_targets_with_tests_are_those_in_the_folder() {
        let targets = [
            target("shop", "proc-macro", "proc-macro", ""),
            target("buy", "test", "bin", ""),
            target("demo", "example", "bin", "").replace("true", "false"),
            target("far", "test", "bin", "").replace("/ws/", "/elsewhere/"),
        ];
        let workspace = workspace(&[package("shop", &targets)]);
        let targets = workspace.test_targets(&workspace.packages()[0]);
        let shown = targets.iter().map(|it| (it.id(), it.label(), &*it.file));
        let expected = [
            ("shop/lib/shop".into(), "shop (library)".into(), "shop.rs"),
            ("shop/test/buy".into(), "buy (test)".into(), "buy.rs"),
        ];
        assert_eq!(shown.collect::<Vec<_>>(), expected);
    }
}
