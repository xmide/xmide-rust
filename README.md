# xmide-rust

The Rust plugin of xmide. With it, a Rust file has what
[rust-analyzer](https://rust-analyzer.github.io) gives: errors and warnings, hover,
completion, go to definition, rename and formatting. The binaries and the examples of the
project can be run, from the Run and Debug panel and beside the tabs of the editor: the IDE
runs them with `cargo run` in the folder of the project. `cargo check`, `clippy`, `build` and
`test`, for the whole workspace, are in the same list. The tests beside the code and in `tests/` are in the Tests panel, by crate
and module, and have a mark in the editor. They are run with `cargo test`, one, some or all;
the tests in comments are not among them.

A folder is a Rust project if it has a `Cargo.lock`, which is the top of a workspace or a
crate on its own. All the crates of a workspace share one rust-analyzer. A project that was
never built has no `Cargo.lock` yet, and the IDE does not see one that git ignores: run
`cargo generate-lockfile` in it, or take it out of `.gitignore`.

## What it needs

- xmide's own repository, `ide/`, beside this one: the plugin API comes from there.
- `rust-analyzer` in your `PATH`: `rustup component add rust-analyzer`.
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
