#!/usr/bin/env bash
# Package the Linux r9term binary with its license into a release tarball.
# usage: linux-tgz.sh BINARY OUTPUT.tgz [VERSION]
set -euo pipefail

if [ "$#" -lt 2 ]; then
	echo "usage: $0 BINARY OUTPUT.tgz [VERSION]" >&2
	exit 2
fi

BINARY=$1
OUTPUT=$2
VERSION=${3:-0.1.0}
[[ $VERSION =~ ^[a-zA-Z0-9._+-]+$ ]] || exit 2
[ -f "$BINARY" ] && [ -x "$BINARY" ] || { echo "error: BINARY $BINARY is not an executable file" >&2; exit 1; }

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH='' cd -- "$SCRIPT_DIR/../../.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/r9term-tgz.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

ROOT="$WORK/r9term-$VERSION-linux-x86_64"
mkdir -p "$ROOT/bin"
install -m 755 "$BINARY" "$ROOT/bin/r9term-desktop"
ln -s r9term-desktop "$ROOT/bin/r9term"
cp "$REPO_ROOT/LICENSE" "$ROOT/LICENSE"

mkdir -p "$(dirname "$OUTPUT")"
tar -C "$WORK" -czf "$OUTPUT" "r9term-$VERSION-linux-x86_64"
