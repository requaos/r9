#!/usr/bin/env bash
# Build a drag-to-Applications r9term.app DMG from a release binary.
# usage: macos-dmg.sh BINARY OUTPUT.dmg [VERSION]
set -euo pipefail

if [ "$#" -lt 2 ]; then
	echo "usage: $0 BINARY OUTPUT.dmg [VERSION]" >&2
	exit 2
fi

BINARY=$1
OUTPUT=$2
VERSION=${3:-0.1.0}
SHORT_VERSION=0.1.0
if [[ $VERSION =~ ^v?([0-9]+\.[0-9]+\.[0-9]+) ]]; then
	SHORT_VERSION=${BASH_REMATCH[1]}
fi
BUNDLE_VERSION=${GITHUB_RUN_NUMBER:-$SHORT_VERSION}

[ "$(uname -s)" = Darwin ] || { echo "error: macOS DMG creation requires Darwin" >&2; exit 1; }
[ -f "$BINARY" ] && [ -x "$BINARY" ] || { echo "error: BINARY $BINARY is not an executable file" >&2; exit 1; }

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/r9term-dmg.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

APP="$WORK/root/r9term.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 755 "$BINARY" "$APP/Contents/MacOS/r9term"
sed \
	-e "s/@SHORT_VERSION@/$SHORT_VERSION/g" \
	-e "s/@BUNDLE_VERSION@/$BUNDLE_VERSION/g" \
	"$SCRIPT_DIR/Info.plist.in" > "$APP/Contents/Info.plist"
/usr/bin/plutil -lint "$APP/Contents/Info.plist" >/dev/null
/usr/bin/codesign --force --sign - "$APP"
/usr/bin/codesign --verify --strict "$APP"
ln -s /Applications "$WORK/root/Applications"

mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"
/usr/bin/hdiutil create \
	-volname "r9term" \
	-srcfolder "$WORK/root" \
	-ov -format UDZO \
	"$OUTPUT"
