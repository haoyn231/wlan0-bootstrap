#!/bin/bash -e

PART_NAME=${1:-}
OUTDIR=${2:-}

[ "$PART_NAME" = persist ] || exit 0
[ -n "$OUTDIR" ] && [ -d "$OUTDIR" ] || {
	echo "persist staging: invalid output directory: $OUTDIR" >&2
	exit 1
}

SOURCE="$(dirname "$(dirname "$(dirname "$(dirname "$(realpath "$0")")")")")/configs.toml"
[ -f "$SOURCE" ] && [ ! -L "$SOURCE" ] && [ -s "$SOURCE" ] || {
	echo "persist staging: wlan0-bootstrap config must be a non-empty regular file: $SOURCE" >&2
	exit 1
}

DEST_DIR="$OUTDIR/wlan0-bootstrap"
DEST="$DEST_DIR/config.toml"
TMP="$DEST.tmp.$$"
mkdir -p "$DEST_DIR"
trap 'rm -f "$TMP"' EXIT HUP INT TERM
install -m 0600 "$SOURCE" "$TMP"
mv -f "$TMP" "$DEST"
trap - EXIT HUP INT TERM
