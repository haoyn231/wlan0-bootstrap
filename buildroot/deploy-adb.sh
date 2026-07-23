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
  REMOTE_CONFIG=/userdata/wlan0-bootstrap/config.toml
  OVERWRITE_CONFIG=0                     Preserve an existing runtime config by default.
  INSTALL_INIT=0                          Also install /etc/init.d/S45wlan0-bootstrap.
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

target="${TARGET:-aarch64-unknown-linux-musl}"
local_bin="${LOCAL_BIN:-${repo_root}/target/${target}/release/wlan0-bootstrap}"
config="${CONFIG:-${repo_root}/configs.toml}"
remote_bin="${REMOTE_BIN:-/root/wlan0-bootstrap}"
remote_config="${REMOTE_CONFIG:-/userdata/wlan0-bootstrap/config.toml}"
overwrite_config="${OVERWRITE_CONFIG:-0}"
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
  adb shell "killall wlan0-bootstrap hostapd 2>/dev/null || true; if [ -f /run/wlan0-bootstrap/dnsmasq.pid ]; then kill \$(cat /run/wlan0-bootstrap/dnsmasq.pid) 2>/dev/null || true; fi; iw dev wlan0_ap del 2>/dev/null || true"
fi

echo "Deploying binary to ${remote_bin}..."
adb push "${local_bin}" "${remote_bin}"
adb shell "chmod 0755 '${remote_bin}'"

if [[ "${remote_config}" == /userdata/* ]] && \
  ! adb shell "awk '\$2 == \"/userdata\" { found = 1 } END { exit found ? 0 : 1 }' /proc/mounts"; then
  echo "/userdata is not mounted; refusing to write runtime config into rootfs" >&2
  exit 1
fi

echo "Deploying config to ${remote_config}..."
adb shell "mkdir -p '$(dirname "${remote_config}")'"
if [[ "${overwrite_config}" == "1" ]] || ! adb shell "test -e '${remote_config}'"; then
  adb push "${config}" "${remote_config}"
  adb shell "chmod 0600 '${remote_config}'"
else
  echo "Preserving existing runtime config: ${remote_config}"
fi

if [[ "${install_init}" == "1" ]]; then
  init_script="${repo_root}/buildroot/package/S45wlan0-bootstrap"
  prepare_script="${repo_root}/buildroot/package/wlan0-bootstrap-userdata-prepare"
  require_file "${init_script}"
  require_file "${prepare_script}"
  echo "Installing default config template..."
  adb shell "mkdir -p /usr/share/wlan0-bootstrap/defaults /usr/libexec"
  adb push "${config}" /usr/share/wlan0-bootstrap/defaults/config.toml
  adb shell "chmod 0600 /usr/share/wlan0-bootstrap/defaults/config.toml"
  adb push "${prepare_script}" /usr/libexec/wlan0-bootstrap-userdata-prepare
  adb shell "chmod 0755 /usr/libexec/wlan0-bootstrap-userdata-prepare"
  echo "Installing init script to /etc/init.d/S45wlan0-bootstrap..."
  adb shell "mkdir -p /etc/init.d"
  adb push "${init_script}" /etc/init.d/S45wlan0-bootstrap
  adb shell "chmod 0755 /etc/init.d/S45wlan0-bootstrap"
fi

echo "Verifying deployed files..."
adb shell "ls -lh '${remote_bin}' '${remote_config}'; grep -E 'ssid_prefix|device_id|ap_name|retain_ap_after_connected_seconds|iw =|\\[\\[services\\]\\]' '${remote_config}'"

if [[ "${start_after}" == "1" ]]; then
  echo "Starting ${remote_bin}..."
  adb shell "RUST_LOG=debug '${remote_bin}' --config '${remote_config}' >/tmp/wlan0-bootstrap-deploy.log 2>&1 &"
  echo "Log: /tmp/wlan0-bootstrap-deploy.log"
fi
