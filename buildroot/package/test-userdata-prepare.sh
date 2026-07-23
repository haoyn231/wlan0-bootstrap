#!/bin/bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PREPARE="$SCRIPT_DIR/wlan0-bootstrap-userdata-prepare"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

fail()
{
	echo "wlan0 userdata prepare test failed: $*" >&2
	exit 1
}

run_prepare()
{
	USERDATA_ROOT="$1/userdata" \
	DATA_DIR="$1/userdata/wlan0-bootstrap" \
	LEGACY_PERSIST_DATA_DIR="$1/persist/wlan0-bootstrap" \
	LEGACY_DATA_DIR="$1/data/wlan0-bootstrap" \
	LEGACY_CONFIG="$1/etc/wlan0-bootstrap/config.toml" \
	DEFAULT_CONFIG="$1/usr/share/wlan0-bootstrap/defaults/config.toml" \
	USERDATA_ASSUME_MOUNTED="${2:-1}" \
		"$PREPARE"
}

prepare_case()
{
	root="$TMP/$1"
	mkdir -p \
		"$root/userdata" \
		"$root/persist/wlan0-bootstrap" \
		"$root/data/wlan0-bootstrap" \
		"$root/etc/wlan0-bootstrap" \
		"$root/usr/share/wlan0-bootstrap/defaults"
	printf 'factory\n' >"$root/usr/share/wlan0-bootstrap/defaults/config.toml"
	echo "$root"
}

root="$(prepare_case unmounted)"
if run_prepare "$root" 0 >/dev/null 2>&1; then
	fail "unmounted userdata was accepted"
fi
[ ! -e "$root/userdata/wlan0-bootstrap/config.toml" ] \
	|| fail "unmounted test wrote persistent config"

root="$(prepare_case legacy-config)"
printf '[paths]\ndata_dir = "/data/wlan0-bootstrap"\nsource = "legacy"\n' \
	>"$root/etc/wlan0-bootstrap/config.toml"
run_prepare "$root" >/dev/null
grep -q "^data_dir = \"$root/userdata/wlan0-bootstrap\"$" \
	"$root/userdata/wlan0-bootstrap/config.toml" \
	|| fail "legacy /etc config data_dir was not migrated"
grep -q '^source = "legacy"$' "$root/userdata/wlan0-bootstrap/config.toml" \
	|| fail "legacy /etc config was not preferred"
[ "$(cat "$root/userdata/wlan0-bootstrap/.schema-version")" = 2 ] \
	|| fail "schema version was not advanced"

root="$(prepare_case persist-config)"
printf '[paths]\ndata_dir = "/persist/wlan0-bootstrap"\nsource = "persist"\n' \
	>"$root/persist/wlan0-bootstrap/config.toml"
printf 'source = "legacy"\n' >"$root/etc/wlan0-bootstrap/config.toml"
run_prepare "$root" >/dev/null
grep -q "^data_dir = \"$root/userdata/wlan0-bootstrap\"$" \
	"$root/userdata/wlan0-bootstrap/config.toml" \
	|| fail "legacy /persist config data_dir was not migrated"
grep -q '^source = "persist"$' "$root/userdata/wlan0-bootstrap/config.toml" \
	|| fail "legacy /persist config was not preferred"

root="$(prepare_case default-config)"
run_prepare "$root" >/dev/null
[ "$(cat "$root/userdata/wlan0-bootstrap/config.toml")" = factory ] \
	|| fail "default config was not installed"

root="$(prepare_case preserve)"
mkdir -p "$root/userdata/wlan0-bootstrap"
printf 'persistent\n' >"$root/userdata/wlan0-bootstrap/config.toml"
printf 'legacy\n' >"$root/etc/wlan0-bootstrap/config.toml"
printf 'persist-token\n' >"$root/persist/wlan0-bootstrap/upload-token"
printf 'old-token\n' >"$root/data/wlan0-bootstrap/upload-token"
printf '{"schema_version":2}\n' >"$root/data/wlan0-bootstrap/desired-state.json"
run_prepare "$root" >/dev/null
[ "$(cat "$root/userdata/wlan0-bootstrap/config.toml")" = persistent ] \
	|| fail "existing userdata config was overwritten"
[ "$(cat "$root/userdata/wlan0-bootstrap/upload-token")" = persist-token ] \
	|| fail "legacy /persist state was not preferred"
[ -s "$root/userdata/wlan0-bootstrap/desired-state.json" ] \
	|| fail "legacy desired state was not imported"
printf 'new-token\n' >"$root/userdata/wlan0-bootstrap/upload-token"
run_prepare "$root" >/dev/null
[ "$(cat "$root/userdata/wlan0-bootstrap/upload-token")" = new-token ] \
	|| fail "second run overwrote userdata state"
[ "$(stat -c '%a' "$root/userdata/wlan0-bootstrap")" = 700 ] \
	|| fail "userdata directory mode is not 0700"
[ "$(stat -c '%a' "$root/userdata/wlan0-bootstrap/config.toml")" = 600 ] \
	|| fail "userdata config mode is not 0600"
[ "$(stat -c '%a' "$root/userdata/wlan0-bootstrap/upload-token")" = 600 ] \
	|| fail "userdata token mode is not 0600"

root="$(prepare_case bad-source)"
rm "$root/usr/share/wlan0-bootstrap/defaults/config.toml"
ln -s /does/not/exist "$root/etc/wlan0-bootstrap/config.toml"
if run_prepare "$root" >/dev/null 2>&1; then
	fail "symlinked config source was accepted"
fi
[ ! -e "$root/userdata/wlan0-bootstrap/.schema-version" ] \
	|| fail "schema advanced after config initialization failure"

root="$(prepare_case bad-destination)"
mkdir -p "$root/userdata/wlan0-bootstrap"
ln -s /does/not/exist "$root/userdata/wlan0-bootstrap/config.toml"
if run_prepare "$root" >/dev/null 2>&1; then
	fail "symlinked userdata config was accepted"
fi

echo "wlan0 userdata prepare tests passed"
