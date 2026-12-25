# xmide-rust

The Rust plugin of xmide. With it, a Rust file is coloured and has what
[rust-analyzer](https://rust-analyzer.github.io) gives: errors and warnings, hover,
completion, go to definition, rename and formatting. Code is commented out and back in with
**Toggle Line Comment** (cmd-/) and **Toggle Block Comment** (shift-alt-a). An apostrophe is
not closed by itself, as it also starts a lifetime (`'static`). The binaries and
the examples of the project can be run, from the Run and Debug panel and beside the tabs of the editor: the IDE
runs them with `cargo run` in the folder of the project. `cargo check`, `clippy`, `build` and
`test`, for the whole workspace, are in the same list. The tests beside the code and in `tests/` are in the Tests panel, by crate
and module, and have a mark in the editor. They are run with `cargo test`, one, some or all;
the tests in comments are not among them.

Above a function that can be run, a test, a module of tests and a type, rust-analyzer says
what can be done there: **Run**, **Debug**, how many implementations a type has. A click
does it with what the IDE already has: a test or a module is run as from the Tests panel,
and one test is debugged as from there; `main` and an example are run or debugged as their
entry of the Run and Debug panel; the implementations are listed in the References panel.
Not from there: the tests in comments and benchmarks. The setting `editor.code_lens` of the
IDE takes them all away.

When a file is saved, rust-analyzer checks the project with `cargo check`. To have the lints
of [clippy](https://doc.rust-lang.org/clippy/) underlined and in the Problems panel too, set
**check** of the Rust plugin to `clippy` in Preferences, or in a settings file, the user's or
the project's:

```toml
xmide.rust.check = "clippy"
```

It counts from the next save. It is not the default because it is slower. A project whose
toolchain has no clippy is still checked with `cargo check`, and you are told once; after
`rustup component add clippy` it is found the next time a file is saved.

The errors and warnings cargo writes in a run are in the Problems panel too, and underlined:
those of `cargo build`, `test`, `clippy` and the rest, from the list or from a run
configuration of your own. So `cargo clippy` shows its lints once, whatever **check** says.
They stay until the same thing is run again, and what rust-analyzer says as well is there
once.

The binaries and the examples can also be debugged, with the bug beside each or with **Start
Debugging** (F5) for the one chosen beside the tabs: cargo builds it, and
[lldb-dap](https://lldb.llvm.org/use/lldbdap.html) runs it, in the folder of the project.
Breakpoints, stepping, the call stack and the variables are the IDE's; a `String`, a `Vec`
and the like are shown as what they hold, by the scripts that come with Rust for lldb. A
single test is debugged from its row in the Tests panel: cargo builds the tests of its
crate, and lldb-dap runs that test alone, in the folder of the crate. Not yet: the
variables cargo sets for a test while it runs, and a workspace that builds for another
machine than this one.

To debug a program with arguments, or with variables in its environment, write a run
configuration of your own in `.xmide/run.toml` (**Run: Edit Run Configurations**, or the
gear of the Run and Debug panel) that runs what cargo built:

```toml
[[run]]
name = "Shop on 8080"
program = "target/debug/shop"
args = ["--port", "8080"]
env = { LOG = "debug" }

[run.debug]
debugger = "lldb"
build = { program = "cargo", args = ["build", "--bin", "shop"] }
```

Debug builds it and starts it under lldb-dap with those arguments, in that environment, in
the folder of the project; Run starts what was last built. If the configuration runs
`cargo run` instead, its arguments are cargo's: name the program and its own arguments
under `[run.debug]`, as `arguments = { program = "${root}/target/debug/shop", args = [] }`.

The tests can be run with coverage: the **%** beside the project in the Tests panel, or
**Tests: Run All With Coverage**. They are run under `cargo llvm-cov`, which builds them
apart, in `target/llvm-cov-target`, so the first such run takes as long as a first build.
The lines the tests ran and did not run are then marked in the editor, and the Tests panel
says how much of each file was run. It needs cargo-llvm-cov (`cargo install cargo-llvm-cov`
and `rustup component add llvm-tools-preview`); without it the IDE says so and runs nothing.
Two packages that each have a test target of the same name are told apart by the order
cargo runs them in.

Where the time of a program goes is shown by **Run: Profile...**: choose a binary or an
example, and use the program; when it ends, or with **Stop and Show**, its tab shows a flame
graph and a table of its functions. Cargo builds it as `--release` does (or with the profile
its arguments name), with the lines of its source and its symbols kept whatever `Cargo.toml`
says, so the first time takes as long as a release build. The program gets no input, and what
it prints is in the Output panel. A configuration of your own that runs `cargo run`, or a
program that is already built, is recorded too; `cargo check` and the like are not programs,
and the IDE says so.

It is recorded with `sample`, which is on every Mac: it looks at every thread each
millisecond, for an hour at most. The time a thread spends waiting is left out, and with it
that of reading files, which cannot be told apart. When the program ends, what it started and
left running ends with it. What the
compiler put inline counts for the function it is in. `sample` first reads the symbols of the
program: of a large one the first seconds are missing, and one that ends within them has
nothing to show. It is only for macOS for now.
It is `cargo run` that starts the program, as at any other time, so it has the variables that
cargo gives it, such as `CARGO_MANIFEST_DIR`, and those of `[env]`. A `runner` that the project
sets for its programs is not used: the one that records takes its place. Cargo is asked twice,
to build and to run, so a project that it builds again each time is built twice. A program that
needs the Rust libraries at run time (`-C prefer-dynamic`) does not start: macOS keeps where
they are from what a script starts.

A program that already runs is debugged with **Debug: Attach to Process...**: choose it in
the list, by its name, and lldb-dap is attached to it. Stop Debugging lets go of it, and it
goes on running. The system decides which programs may be attached to, and a program
built without its symbols shows no source.

The Crates panel looks for crates on crates.io and adds one to a package. Type what to
look for and press Search: `cargo search` gives up to 20 crates, each with its latest
version and what it says of itself. Add, Dev and Build run `cargo add` for the package named
above the list, into its dependencies, or those of its tests, or of its build script; with
several packages, a click on that name takes the next. With several projects in the folder,
it says which one the package is in, and Next package takes the next. What cargo says when it
fails (no network, no such crate) is shown in the panel. Cargo knows no more of a crate here:
for its features and older versions, see crates.io. The panel is there only while the open
folder has a Rust project, in it or in a folder inside. It offers the packages of the projects
that are open in any window: a project that is closed takes its packages with it, and its runs
of tests are stopped.

A folder is a Rust project if it has a `Cargo.lock`, which is the top of a workspace or a
crate on its own. All the crates of a workspace share one rust-analyzer. A project that was
never built has no `Cargo.lock` yet, and the IDE does not see one that git ignores: there
the outermost folder with a `Cargo.toml` is the project. Not found: a crate kept out of the
workspace it is inside, unless it has a `Cargo.lock` of its own that the IDE sees.

## What it needs

- xmide's own repository, `ide/`, beside this one: the plugin API comes from there.
- `rust-analyzer` in your `PATH`: `rustup component add rust-analyzer`. Without it the IDE says
  so, with that command. rustup puts a `rust-analyzer` in the `PATH` also when the component is
  not installed: then the server ends at once, and its output, in the Output panel, says why.
- To check with clippy, `rustup component add clippy`.
- To debug, `lldb-dap`: in your `PATH`, as LLVM installs it, or on macOS with Xcode or its
  Command Line Tools (`xcode-select --install`), where the plugin finds it by itself. If it
  is missing, the IDE says how to get it when you debug. On macOS, the system may ask for
  your password the first time something is debugged after you log in; `sudo
  DevToolsSecurity -enable` stops that, for every debugger.
- Once, to build the plugin: `rustup target add wasm32-wasip2`.

## Build and install

```sh
cargo build --target wasm32-wasip2 --release
```

Then, in xmide, run **Plugins: Install from Folder...** from the command palette and choose
this folder. After a change, build and install again.

While working on it, xmide can load the plugin from here instead. From `ide/`, this takes
every plugin whose repository is beside it, and **Plugins: Reload Plugins** takes a new build:

```sh
XMIDE_PLUGINS_DIR=.. cargo run
```

## Check

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## The grammar

Rust files are coloured with [tree-sitter-rust](https://github.com/tree-sitter/tree-sitter-rust)
0.24.2, in `grammar/rust.wasm`, and the query that comes with it, `queries/highlights.scm`,
both unchanged. They are under the MIT licence, in `grammar/LICENSE`. They are ready to use:
`grammar/build.sh` is only for another version of the grammar, and says what it needs.

`queries/injections.scm` is ours. It finds the strings that hold another language, which are
coloured as that when the plugin `xmide-wasm` is installed, and as any string without it:

- WIT, after `inline:` in `wit_bindgen::generate!` and `wasmtime::component::bindgen!`, also by
  their short names;
- WAT, given to `wat::parse_str`.

A string with escapes in it, such as `\n` or `\"`, stays a string: write it as `r#"..."#`.

## The logo

The plugin's icon (`icon.svg`, and `icon-dark.svg` for dark themes) is the Rust logo. The Rust
and Cargo logos are owned by the [Rust Foundation](https://rustfoundation.org) and distributed
under the [Creative Commons Attribution 4.0 licence](https://creativecommons.org/licenses/by/4.0/);
their use is also governed by the Foundation's
[trademark policy](https://rustfoundation.org/policy/rust-trademark-policy/). `icon.svg` is
the logo unchanged; in `icon-dark.svg` only its colour was changed, from black to a light
grey. The logo is here to say that the plugin is for Rust code. This plugin is not made,
endorsed or supported by the Rust Project or the Rust Foundation.
