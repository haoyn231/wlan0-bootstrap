#!/bin/bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PREPARE="$SCRIPT_DIR/wlan0-bootstrap-persist-prepare"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

fail()
{
	echo "wlan0 persist prepare test failed: $*" >&2
	exit 1
}

run_prepare()
{
	PERSIST_ROOT="$1/persist" \
	DATA_DIR="$1/persist/wlan0-bootstrap" \
	LEGACY_DATA_DIR="$1/data/wlan0-bootstrap" \
	LEGACY_CONFIG="$1/etc/wlan0-bootstrap/config.toml" \
	FACTORY_CONFIG="$1/usr/share/wlan0-bootstrap/config.toml" \
	PERSIST_ASSUME_MOUNTED="${2:-1}" \
		"$PREPARE"
}

prepare_case()
{
	root="$TMP/$1"
	mkdir -p \
		"$root/persist" \
		"$root/data/wlan0-bootstrap" \
		"$root/etc/wlan0-bootstrap" \
		"$root/usr/share/wlan0-bootstrap"
	printf 'factory\n' >"$root/usr/share/wlan0-bootstrap/config.toml"
	echo "$root"
}

root="$(prepare_case unmounted)"
if run_prepare "$root" 0 >/dev/null 2>&1; then
	fail "unmounted persist was accepted"
fi
[ ! -e "$root/persist/wlan0-bootstrap/config.toml" ] \
	|| fail "unmounted test wrote persistent config"

root="$(prepare_case legacy-config)"
printf 'legacy\n' >"$root/etc/wlan0-bootstrap/config.toml"
run_prepare "$root" >/dev/null
[ "$(cat "$root/persist/wlan0-bootstrap/config.toml")" = legacy ] \
	|| fail "legacy /etc config was not preferred"
[ "$(cat "$root/persist/wlan0-bootstrap/.schema-version")" = 2 ] \
	|| fail "schema version was not advanced"

root="$(prepare_case factory-config)"
run_prepare "$root" >/dev/null
[ "$(cat "$root/persist/wlan0-bootstrap/config.toml")" = factory ] \
	|| fail "factory config was not installed"

root="$(prepare_case preserve)"
mkdir -p "$root/persist/wlan0-bootstrap"
printf 'persistent\n' >"$root/persist/wlan0-bootstrap/config.toml"
printf 'legacy\n' >"$root/etc/wlan0-bootstrap/config.toml"
printf 'old-token\n' >"$root/data/wlan0-bootstrap/upload-token"
run_prepare "$root" >/dev/null
[ "$(cat "$root/persist/wlan0-bootstrap/config.toml")" = persistent ] \
	|| fail "existing persistent config was overwritten"
[ "$(cat "$root/persist/wlan0-bootstrap/upload-token")" = old-token ] \
	|| fail "legacy state was not imported"
printf 'new-token\n' >"$root/persist/wlan0-bootstrap/upload-token"
run_prepare "$root" >/dev/null
[ "$(cat "$root/persist/wlan0-bootstrap/upload-token")" = new-token ] \
	|| fail "second run overwrote persistent state"
[ "$(stat -c '%a' "$root/persist/wlan0-bootstrap")" = 700 ] \
	|| fail "persistent directory mode is not 0700"
[ "$(stat -c '%a' "$root/persist/wlan0-bootstrap/config.toml")" = 600 ] \
	|| fail "persistent config mode is not 0600"
[ "$(stat -c '%a' "$root/persist/wlan0-bootstrap/upload-token")" = 600 ] \
	|| fail "persistent token mode is not 0600"

root="$(prepare_case bad-source)"
rm "$root/usr/share/wlan0-bootstrap/config.toml"
ln -s /does/not/exist "$root/etc/wlan0-bootstrap/config.toml"
if run_prepare "$root" >/dev/null 2>&1; then
	fail "symlinked config source was accepted"
fi
[ ! -e "$root/persist/wlan0-bootstrap/.schema-version" ] \
	|| fail "schema advanced after config migration failure"

echo "wlan0 persist prepare tests passed"

