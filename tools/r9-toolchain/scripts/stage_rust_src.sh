#!/bin/sh
# tools/r9-toolchain/scripts/stage_rust_src.sh — Stage-0B rust-src staging.
#
# Prepares a pinned rust-lang/rust checkout
# (842bd5be253e17831e318fdbd9d01d716557cc75, rustc 1.95.0-nightly) for the
# r9 Stage-0B pure-Rust rustc build:
#   1. verifies (and applies, unless --dry-run) the r9 rustc patch queue in
#      order: 0001-host-triples-r9, 0002-pipe-procmacro-r9,
#      0003-static-cranelift-r9, 0004-r9-std-pal;
#   2. overlays sys/src/libstd_r9/overlay/files/ into $R9_RUST_SRC/library/std/
#      path-for-path, copying only files whose content differs.
#
# Idempotent: already-applied patches are recognized with
# `git apply --reverse --check` and skipped, identical overlay files are left
# untouched.  Any conflict is reported before the source tree is modified.
#
# Usage:
#   sh tools/r9-toolchain/scripts/stage_rust_src.sh --help
#   sh tools/r9-toolchain/scripts/stage_rust_src.sh --dry-run
#   R9_RUST_SRC=/path/to/rust sh tools/r9-toolchain/scripts/stage_rust_src.sh
#
# Environment:
#   R9_RUST_SRC   rust-lang/rust checkout (default target/stage0-src/rust)
#
# --dry-run validates the local overlay and patch queue and, when the tree is
# present, performs read-only git apply --check and overlay comparisons without
# modifying anything.  It succeeds offline when R9_RUST_SRC is absent.

set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../.." && pwd)

RUST_REV=842bd5be253e17831e318fdbd9d01d716557cc75
PATCH_DIR="$ROOT/tools/r9-toolchain/patches/rustc"
PATCH1="$PATCH_DIR/0001-host-triples-r9.patch"
PATCH2="$PATCH_DIR/0002-pipe-procmacro-r9.patch"
PATCH3="$PATCH_DIR/0003-static-cranelift-r9.patch"
PATCH4="$PATCH_DIR/0004-r9-std-pal.patch"
PATCHES="$PATCH1 $PATCH2 $PATCH3 $PATCH4"
OVERLAY_FILES="$ROOT/sys/src/libstd_r9/overlay/files"
OVERLAY_STD="$OVERLAY_FILES/std"
RUST_SRC=${R9_RUST_SRC:-$ROOT/target/stage0-src/rust}

die() {
	printf 'stage_rust_src: %s\n' "$*" >&2
	exit 2
}

note() {
	printf 'stage_rust_src: %s\n' "$*"
}

usage() {
	cat <<'EOF'
Usage: sh tools/r9-toolchain/scripts/stage_rust_src.sh [options]

Stage the pinned rust-lang/rust checkout for the r9 Stage-0B build:
overlay sys/src/libstd_r9/overlay/files/ into library/std/, and verify/apply
the r9 rustc patch queue (0001-host-triples-r9, 0002-pipe-procmacro-r9,
0003-static-cranelift-r9, 0004-r9-std-pal).

Options:
  -h, --help   show this help and exit
  --dry-run    validate local inputs; if R9_RUST_SRC exists, run read-only
               git apply --check and overlay diffs without writing anything
               (succeeds offline even when R9_RUST_SRC is absent)

Environment:
  R9_RUST_SRC  rust-lang/rust checkout at
               rust-lang/rust@842bd5be253e17831e318fdbd9d01d716557cc75
               (default target/stage0-src/rust)

Patch queue (apply order):
  tools/r9-toolchain/patches/rustc/0001-host-triples-r9.patch
  tools/r9-toolchain/patches/rustc/0002-pipe-procmacro-r9.patch
  tools/r9-toolchain/patches/rustc/0003-static-cranelift-r9.patch
  tools/r9-toolchain/patches/rustc/0004-r9-std-pal.patch

The overlay places overlay/files/std/... at library/std/... path-for-path;
0004-r9-std-pal carries the exact-string std PAL edits from
xtask/src/std_overlay.rs::EDITS for the in-tree std build.
EOF
}

DRY_RUN=0
while [ "$#" -gt 0 ]; do
	case "$1" in
	-h | --help)
		usage
		exit 0
		;;
	--dry-run)
		DRY_RUN=1
		;;
	*)
		die "unknown argument: $1 (try --help)"
		;;
	esac
	shift
done

check_diff() {
	[ -f "$1" ] || die "missing patch: $1"
	if ! grep -q '^--- ' "$1" || ! grep -q '^+++ ' "$1" || ! grep -q '^@@ ' "$1"; then
		die "not a unified diff: $1"
	fi
}

for patch in $PATCHES; do
	check_diff "$patch"
done
[ -d "$OVERLAY_STD" ] || die "missing overlay directory: $OVERLAY_STD"

mkdir -p "$ROOT/target"
WORK=$(mktemp -d "$ROOT/target/stage0-stage-rust-src.XXXXXX")
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

(cd "$OVERLAY_STD" && find . -type f) | LC_ALL=C sort | sed 's|^\./||' >"$WORK/overlay.list"
[ -s "$WORK/overlay.list" ] || die "overlay has no files: $OVERLAY_STD"
overlay_total=$(wc -l <"$WORK/overlay.list" | tr -d ' ')

if [ ! -d "$RUST_SRC" ]; then
	if [ "$DRY_RUN" = "1" ]; then
		note "dry-run: R9_RUST_SRC=$RUST_SRC is absent; would verify/apply patch queue and overlay $overlay_total file(s) there"
		for patch in $PATCHES; do
			note "dry-run: patch queue: $patch"
		done
		exit 0
	fi
	die "R9_RUST_SRC=$RUST_SRC is not a directory; fetch rust-lang/rust@$RUST_REV there (or run with --dry-run)"
fi
[ -d "$RUST_SRC/library/std" ] ||
	die "R9_RUST_SRC=$RUST_SRC lacks library/std (is it a rust-lang/rust checkout?)"

if [ -d "$RUST_SRC/.git" ]; then
	head=$(git -C "$RUST_SRC" rev-parse HEAD 2>/dev/null || true)
	if [ -n "$head" ] && [ "$head" != "$RUST_REV" ]; then
		note "warning: $RUST_SRC is at $head (pinned rustc is $RUST_REV)"
	fi
fi

patch_state() {
	# Prints "applied", "pending" or "conflict".
	if git -C "$RUST_SRC" apply --reverse --check -p1 "$1" >/dev/null 2>&1; then
		printf 'applied\n'
	elif git -C "$RUST_SRC" apply --check -p1 "$1" >/dev/null 2>&1; then
		printf 'pending\n'
	else
		printf 'conflict\n'
	fi
}

preflight_failed=0
idx=0
for patch in $PATCHES; do
	idx=$((idx + 1))
	state=$(patch_state "$patch")
	printf '%s\n' "$state" >"$WORK/state.$idx"
	if [ "$state" = "conflict" ]; then
		preflight_failed=1
	fi
done
if [ "$preflight_failed" != "0" ]; then
	note "patch preflight failed for R9_RUST_SRC=$RUST_SRC"
	for patch in $PATCHES; do
		note "checking $(basename "$patch"):"
		git -C "$RUST_SRC" apply --check -p1 "$patch" >&2 || true
	done
	die "patch queue does not apply cleanly (tree drifted or partially patched)"
fi

pending=""
seen_pending=0
idx=0
for patch in $PATCHES; do
	idx=$((idx + 1))
	state=$(cat "$WORK/state.$idx")
	if [ "$state" = "pending" ]; then
		pending="$pending $patch"
		seen_pending=1
	elif [ "$state" = "applied" ] && [ "$seen_pending" = "1" ]; then
		die "$(basename "$patch") is applied while an earlier patch is pending; tree is out of apply order"
	fi
done

# Check all pending patches together in apply order (git apply accepts a
# sequence of patch files on one invocation).
if [ -n "$pending" ]; then
	# shellcheck disable=SC2086
	if ! git -C "$RUST_SRC" apply --check -p1 $pending >/dev/null 2>&1; then
		# shellcheck disable=SC2086
		git -C "$RUST_SRC" apply --check -p1 $pending >&2 || true
		die "combined patch queue check failed"
	fi
fi

overlay_added=0
overlay_updated=0
overlay_unchanged=0
while IFS= read -r rel; do
	src="$OVERLAY_STD/$rel"
	dst="$RUST_SRC/library/std/$rel"
	if [ -f "$dst" ] && cmp -s "$src" "$dst"; then
		overlay_unchanged=$((overlay_unchanged + 1))
	elif [ -f "$dst" ]; then
		overlay_updated=$((overlay_updated + 1))
	else
		overlay_added=$((overlay_added + 1))
	fi
done <"$WORK/overlay.list"

if [ "$DRY_RUN" = "1" ]; then
	note "dry-run: rust-src tree $RUST_SRC at pinned layout (overlay: $overlay_total files: $overlay_added add, $overlay_updated update, $overlay_unchanged unchanged)"
	idx=0
	for patch in $PATCHES; do
		idx=$((idx + 1))
		state=$(cat "$WORK/state.$idx")
		note "dry-run: $(basename "$patch")=$state"
		if [ "$state" = "pending" ]; then
			note "dry-run: would apply $(basename "$patch")"
		fi
	done
	note "dry-run: would overlay $overlay_added new and $overlay_updated changed file(s) into $RUST_SRC/library/std"
	exit 0
fi

idx=0
for patch in $PATCHES; do
	idx=$((idx + 1))
	state=$(cat "$WORK/state.$idx")
	if [ "$state" = "pending" ]; then
		git -C "$RUST_SRC" apply -p1 "$patch"
		note "applied $(basename "$patch")"
	else
		note "already applied $(basename "$patch")"
	fi
done

while IFS= read -r rel; do
	src="$OVERLAY_STD/$rel"
	dst="$RUST_SRC/library/std/$rel"
	if [ -f "$dst" ] && cmp -s "$src" "$dst"; then
		continue
	fi
	mkdir -p "$(dirname "$dst")"
	if [ -f "$dst" ]; then
		chmod u+w "$dst" 2>/dev/null || true
	fi
	cp "$src" "$dst"
done <"$WORK/overlay.list"

note "overlaid $overlay_total file(s) into $RUST_SRC/library/std ($overlay_added added, $overlay_updated updated, $overlay_unchanged unchanged)"
