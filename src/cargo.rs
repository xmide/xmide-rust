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
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    crate_types: Vec<String>,
    /// The features without which cargo does not build it.
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramKind {
    Binary,
    Example,
}

/// Something `cargo run` can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub kind: ProgramKind,
    pub package: String,
    pub name: String,
    pub features: Vec<String>,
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
}

/// What can be run in a workspace with these `programs`, as [`programs`] gives them: its
/// binaries, so that the first is what the IDE offers to run, the commands for all of it, and
/// its examples, which may be many.
pub fn entries(programs: &[Program]) -> Vec<Entry> {
    let entries = programs.iter().zip(labels(programs));
    let entries = entries.map(|(program, label)| Entry {
        id: program.id(),
        label,
        args: program.run_args(),
    });
    let mut entries: Vec<_> = entries.collect();
    let commands = COMMANDS.iter().map(|(command, options)| {
        let args = std::iter::once(command).chain(*options);
        Entry {
            id: format!("cargo:{command}"),
            label: format!("cargo {command}"),
            args: args.map(|arg| (*arg).to_owned()).collect(),
        }
    });
    let binaries = programs.partition_point(|it| it.kind == ProgramKind::Binary);
    entries.splice(binaries..binaries, commands);
    entries
}

/// The binaries of the workspace, then its examples, each in cargo's order.
///
/// # Errors
/// If the text is not what `cargo metadata` prints.
pub fn programs(metadata: &str) -> Result<Vec<Program>, String> {
    let metadata: Metadata = serde_json::from_str(metadata).map_err(|error| error.to_string())?;
    let mut programs = Vec::new();
    for package in metadata.packages {
        for target in package.targets {
            let is = |kind: &str| target.kind.iter().any(|it| it == kind);
            let kind = match (is("bin"), is("example")) {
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
                name: target.name,
                features: target.required_features,
            });
        }
    }
    programs.sort_by_key(|program| program.kind == ProgramKind::Example);
    Ok(programs)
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
                "edition": "2024"{more}}}"#
        )
    }

    fn package(name: &str, targets: &[String]) -> String {
        let targets = targets.join(",");
        format!(r#"{{"name": "{name}", "version": "0.1.0", "targets": [{targets}]}}"#)
    }

    fn metadata(packages: &[String]) -> String {
        format!(r#"{{"packages": [{}], "version": 1}}"#, packages.join(","))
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
        let programs = programs(&metadata(&[shop, tools])).unwrap();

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
    }

    #[test]
    fn a_label_has_the_crate_only_when_the_name_is_not_enough() {
        let targets = [
            target("main", "bin", "bin", ""),
            target("shop", "bin", "bin", ""),
            target("shop", "example", "bin", ""),
        ];
        let other = package("b", &targets[..1]);
        let programs = programs(&metadata(&[package("a", &targets), other])).unwrap();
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
        let programs = programs(&metadata(&[package("shop", &targets)])).unwrap();
        let shown = |entries: Vec<Entry>| {
            let shown = entries.into_iter().map(|it| (it.id, it.label));
            shown.unzip::<_, _, Vec<_>, Vec<_>>()
        };
        let (ids, labels) = shown(entries(&programs));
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
        let args = entries(&[]).into_iter().map(|it| it.args.join(" "));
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
    fn what_is_not_metadata_is_an_error() {
        assert!(programs("").is_err());
        assert!(programs("{}").is_err());
        assert_eq!(programs(&metadata(&[])), Ok(Vec::new()));
    }
}
