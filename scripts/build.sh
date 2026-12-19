#!/bin/sh
# Builds the code-craft program in release mode and copies it into the plugin
# (plugins/code-craft/bin/code-craft), where the hooks and the facts command
# expect it. Run from anywhere; needs a Rust toolchain.
set -eu
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

if command -v cargo >/dev/null 2>&1; then
  cargo=cargo
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
  cargo="$HOME/.cargo/bin/cargo"
elif command -v rustup >/dev/null 2>&1 && rustup which cargo >/dev/null 2>&1; then
  cargo=$(rustup which cargo)
else
  echo "build.sh: cargo not found; install a Rust toolchain (https://rustup.rs) and try again" >&2
  exit 1
fi

# The output directory is named here, so a CARGO_TARGET_DIR or build.target-dir
# setting does not move the binary away from where the copy below looks for it.
"$cargo" build --release --locked --manifest-path "$repo/Cargo.toml" --target-dir "$repo/target" -p code-craft
mkdir -p "$repo/plugins/code-craft/bin"
rm -f "$repo/plugins/code-craft/bin/code-craft.tmp"
cp "$repo/target/release/code-craft" "$repo/plugins/code-craft/bin/code-craft.tmp"
chmod 755 "$repo/plugins/code-craft/bin/code-craft.tmp"
# Strip local symbols with the system tool (cargo's own strip needs an LLVM
# tool that some toolchains lack). On macOS stripping breaks the ad-hoc code
# signature, so the binary is signed again. If the result still does not run
# (seen with Rust 1.100 on macOS 27), the unstripped binary is used: a failure
# here only costs size.
tmp="$repo/plugins/code-craft/bin/code-craft.tmp"
if command -v strip >/dev/null 2>&1 && strip -x "$tmp" 2>/dev/null; then
  if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "$tmp" >/dev/null 2>&1 || true
  fi
  # The subshell keeps bash's "Killed: 9" notice off the terminal.
  if [ "$( ( "$tmp" --version >/dev/null 2>&1; echo $? ) 2>/dev/null)" != 0 ]; then
    # A new file, not an overwrite: macOS remembers a rejected file.
    rm -f "$tmp"
    cp "$repo/target/release/code-craft" "$tmp"
    chmod 755 "$tmp"
  fi
fi
mv "$repo/plugins/code-craft/bin/code-craft.tmp" "$repo/plugins/code-craft/bin/code-craft"
echo "built $repo/plugins/code-craft/bin/code-craft ($("$repo/plugins/code-craft/bin/code-craft" --version))"
