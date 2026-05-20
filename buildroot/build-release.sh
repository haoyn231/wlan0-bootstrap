#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  buildroot/build-release.sh

Environment:
  TARGET=aarch64-unknown-linux-musl       Rust target triple.
  CARGO=cargo                             Cargo command path.
  RUSTFLAGS="-C linker=rust-lld"          Link with rust-lld for musl target.

Examples:
  buildroot/build-release.sh
  RUSTFLAGS="-C linker=/path/to/aarch64-linux-musl-ld" buildroot/build-release.sh
USAGE
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"

target="${TARGET:-aarch64-unknown-linux-musl}"
cargo_bin="${CARGO:-cargo}"

if ! command -v "${cargo_bin}" >/dev/null 2>&1; then
  cat >&2 <<EOF
missing build tool: ${cargo_bin}

Install the host toolchain first:
  buildroot/TOOLCHAIN.md
EOF
  exit 1
fi

cd "${repo_root}"

echo "Building wlan0-bootstrap for ${target}..."
rustflags="${RUSTFLAGS:--C linker=rust-lld}"
RUSTFLAGS="${rustflags}" "${cargo_bin}" build --target="${target}" --release

output="${repo_root}/target/${target}/release/wlan0-bootstrap"
echo "Build complete: ${output}"
file "${output}" || true
