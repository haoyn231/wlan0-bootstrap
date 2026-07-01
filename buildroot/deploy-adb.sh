#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  buildroot/deploy-adb.sh

Environment:
  TARGET=aarch64-unknown-linux-musl
  LOCAL_BIN=target/${TARGET}/release/wlan0-bootstrap
  CONFIG=configs.toml
  REMOTE_BIN=/root/wlan0-bootstrap
  REMOTE_CONFIG=/etc/wlan0-bootstrap/config.toml
  INSTALL_INIT=0                          Also install SDK /etc/init.d/S45wlan0-bootstrap.
  SDK_ROOT=                               SDK checkout root, auto-detected by default.
  STOP_EXISTING=1                         Stop old wlan0-bootstrap/hostapd/dnsmasq first.
  START_AFTER=0                           Start REMOTE_BIN after deploy.

Examples:
  buildroot/deploy-adb.sh
  START_AFTER=1 buildroot/deploy-adb.sh
  REMOTE_BIN=/usr/bin/wlan0-bootstrap INSTALL_INIT=1 buildroot/deploy-adb.sh
USAGE
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"

find_sdk_root() {
  local dir="${repo_root}"
  while [[ "${dir}" != "/" ]]; do
    if [[ -f "${dir}/buildroot/package/rockchip/wlan0-bootstrap/S45wlan0-bootstrap" ]]; then
      printf '%s\n' "${dir}"
      return 0
    fi
    dir="$(dirname "${dir}")"
  done
  return 1
}

sdk_root="${SDK_ROOT:-$(find_sdk_root || true)}"
target="${TARGET:-aarch64-unknown-linux-musl}"
local_bin="${LOCAL_BIN:-${repo_root}/target/${target}/release/wlan0-bootstrap}"
config="${CONFIG:-${repo_root}/configs.toml}"
remote_bin="${REMOTE_BIN:-/root/wlan0-bootstrap}"
remote_config="${REMOTE_CONFIG:-/etc/wlan0-bootstrap/config.toml}"
install_init="${INSTALL_INIT:-0}"
stop_existing="${STOP_EXISTING:-1}"
start_after="${START_AFTER:-0}"

require_file() {
  if [[ ! -f "$1" ]]; then
    echo "missing file: $1" >&2
    exit 1
  fi
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "missing required command: $1" >&2
    exit 1
  fi
}

require_cmd adb
require_file "${local_bin}"
require_file "${config}"

device_count="$(adb devices | awk 'NR > 1 && $2 == "device" { count++ } END { print count + 0 }')"
if [[ "${device_count}" != "1" ]]; then
  adb devices >&2
  echo "expected exactly one adb device, got ${device_count}" >&2
  exit 1
fi

if [[ "${stop_existing}" == "1" ]]; then
  adb shell "killall wlan0-bootstrap hostapd dnsmasq 2>/dev/null || true; iw dev wlan0_ap del 2>/dev/null || true"
fi

echo "Deploying binary to ${remote_bin}..."
adb push "${local_bin}" "${remote_bin}"
adb shell "chmod +x '${remote_bin}'"

echo "Deploying config to ${remote_config}..."
adb shell "mkdir -p '$(dirname "${remote_config}")'"
adb push "${config}" "${remote_config}"

if [[ "${install_init}" == "1" ]]; then
  if [[ -z "${sdk_root}" ]]; then
    echo "missing SDK root; set SDK_ROOT to install the Buildroot init script" >&2
    exit 1
  fi
  init_script="${sdk_root}/buildroot/package/rockchip/wlan0-bootstrap/S45wlan0-bootstrap"
  require_file "${init_script}"
  echo "Installing init script to /etc/init.d/S45wlan0-bootstrap..."
  adb shell "mkdir -p /etc/init.d"
  adb push "${init_script}" /etc/init.d/S45wlan0-bootstrap
  adb shell "chmod +x /etc/init.d/S45wlan0-bootstrap"
fi

echo "Verifying deployed files..."
adb shell "ls -lh '${remote_bin}' '${remote_config}'; grep -E 'ssid_prefix|password|device_id|ap_name|retain_ap_after_connected_seconds|iw =|\\[\\[services\\]\\]' '${remote_config}'"

if [[ "${start_after}" == "1" ]]; then
  echo "Starting ${remote_bin}..."
  adb shell "RUST_LOG=debug '${remote_bin}' --config '${remote_config}' >/tmp/wlan0-bootstrap-deploy.log 2>&1 &"
  echo "Log: /tmp/wlan0-bootstrap-deploy.log"
fi
