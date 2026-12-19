#!/bin/sh
# Builds rust.wasm, the grammar, as `tree-sitter build --wasm` would make it.
#
#   grammar/build.sh [the folder of the sources of tree-sitter-rust]
#
# The file here was built from tree-sitter-rust 0.24.2 (MIT, see LICENSE), as it is on
# crates.io: the crate with the SHA-256
# 439e577dbe07423ec2582ac62c7531120dbfccfa6e5f92406f93dd271a120e45. `cargo info
# tree-sitter-rust@0.24.2` puts its sources in cargo's registry, where they are looked for
# if no folder is given. The query, queries/highlights.scm, is the one that comes with it.
#
# It needs a clang that knows the wasm32 target (Apple's does) and the rust-lld that comes
# with Rust, called as the linker for WebAssembly, wasm-ld. The headers in include/ declare
# the few functions of the C library a grammar uses, which the IDE gives it when it runs.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
source=${1:-$(echo "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/tree-sitter-rust-0.24.2)}
tools=$(mktemp -d)
trap 'rm -rf "$tools"' EXIT
host=$(rustc -vV | sed -n 's/^host: //p')
sysroot=$(rustc --print sysroot)
# The linker may need the LLVM library of Rust, which it does not find by itself.
cat >"$tools/wasm-ld" <<END
#!/bin/sh
export DYLD_LIBRARY_PATH="$sysroot/lib" LD_LIBRARY_PATH="$sysroot/lib"
exec "$sysroot/lib/rustlib/$host/bin/rust-lld" -flavor wasm "\$@"
END
chmod +x "$tools/wasm-ld"
PATH="$tools:$PATH" clang --target=wasm32-unknown-unknown -ffreestanding -nostdlib \
    -fPIC -shared -Os -fvisibility=hidden -fno-exceptions \
    -I "$here/include" -I "$source/src" \
    -Wl,--export=tree_sitter_rust -Wl,--allow-undefined -Wl,--no-entry \
    -o "$here/rust.wasm" "$source/src/parser.c" "$source/src/scanner.c"
