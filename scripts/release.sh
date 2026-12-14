#!/usr/bin/env bash
# Packs a release into target/dist/: `tj` for Windows (64-bit) and Linux (x86_64, 64-bit and
# 32-bit ARM), each with the web host and runtime beside it, so it needs no checkout.
# `--publish` also makes it a GitHub release, tagged with the version in Cargo.toml.
# Phone apps still need a checkout of the same tag, as Gradle and Xcode build the runtime.
#
# Runs on Windows in Git Bash, with what scripts/linux-release.sh needs in WSL (TJ_WSL names it).
# First raise `version` in Cargo.toml in a pull request of its own.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TJ_COMMIT=$(git rev-parse --short=12 HEAD)
export TJ_COMMIT
clean() { [[ -z "$(git status --porcelain --untracked-files=no)" ]] || { echo "commit your changes first" >&2; exit 1; }; }
if [[ "${1:-}" == "--publish" ]]; then
  git fetch -q origin main --tags
  clean
  [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] || { echo "publish from the latest main" >&2; exit 1; }
  [[ -z "$(git tag -l "v$version")" ]] || { echo "v$version is published; raise the version in Cargo.toml" >&2; exit 1; }
fi

cargo web --locked
cargo web-aot --locked
cargo build --locked --release -p tj-cli
# As input, because WSL reads a command line twice and Windows paths hold spaces.
WSLENV=TJ_COMMIT wsl -d "${TJ_WSL:-Ubuntu-24.04}" -- bash -l <<'LINUX'
export PATH="$HOME/.local/zig:$PATH" CARGO_TARGET_DIR="$HOME/.cache/tj-target"
bash scripts/linux-release.sh
LINUX

# pack <name> <binary>: the same folders as a checkout, which is where `tj` looks.
pack() {
  local dir="$stage/$1" wasm=wasm32-unknown-unknown/small
  mkdir -p "$dir/target/$wasm" "$dir/target/aot/$wasm"
  cp "$2" "$dir/"
  git archive HEAD hosts/web LICENSE-APACHE LICENSE-MIT NOTICE THIRD-PARTY-LICENSES.txt | tar -x -C "$dir" # never a stray local file
  cp "target/$wasm/tj_wasm.wasm" "$dir/target/$wasm/"
  cp "target/aot/$wasm/tj_wasm.wasm" "$dir/target/aot/$wasm/"
}

stage=$(mktemp -d)
out=$PWD/target/dist/$version
mkdir -p "$out"
name=tinyjump-$version-windows-x86_64
pack "$name" target/release/tj.exe
(cd "$stage" && /c/Windows/System32/tar.exe -a -cf "$name.zip" "$name" && mv "$name.zip" "$out/")
for t in x86_64:x86_64-unknown-linux-musl arm64:aarch64-unknown-linux-musl armv7:armv7-unknown-linux-musleabihf; do
  name=tinyjump-$version-linux-${t%%:*}
  cp "target/dist/tj-${t#*:}" "$stage/tj"
  pack "$name" "$stage/tj"
  tar -C "$stage" --mode=755 --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
done
(cd "$out" && sha256sum tinyjump-"$version"-* > SHA256SUMS)
ls -l "$out"

[[ "${1:-}" == "--publish" ]] || exit 0
clean # nothing changed while it was building
gh release create "v$version" "$out"/tinyjump-"$version"-* "$out/SHA256SUMS" --target "$(git rev-parse HEAD)" --title "tinyjump $version" --generate-notes
