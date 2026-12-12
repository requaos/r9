#!/bin/sh
# End-to-end STD-K06 cross-check: build the checker, build the real rhello
# and APEX ELFs when asked, and require every image to pass with zero
# warnings.  Run from anywhere; paths are resolved from this script.
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/../../.." && pwd)
crate="$root/tools/r9-toolchain/crates/r9-elfcheck"
build_rhello=0
build_apex=0
require_apex=0
quiet=0

usage() {
	cat <<'EOF'
usage: cross_check.sh [OPTIONS]

options:
  --build-rhello   build target/std/{x86_64,aarch64}/rhello.elf first
  --build-apex     build vendor/apex's C and C++ smoke ELFs in its devshell
  --require-apex   fail if no vendor/apex ELF is present
  --quiet          pass --quiet to r9-elfcheck
  -h, --help       show this help

Environment:
  R9_ELFCHECK      path to an already-built r9-elfcheck binary
  CARGO_TARGET_DIR passed through to cargo; the default target is used for
                   the checker binary unless R9_ELFCHECK is set
EOF
}

while [ $# -gt 0 ]; do
	case "$1" in
		--build-rhello) build_rhello=1 ;;
		--build-apex) build_apex=1 ;;
		--require-apex) require_apex=1 ;;
		--quiet) quiet=1 ;;
		-h|--help) usage; exit 0 ;;
		*) echo "cross_check: unknown option $1" >&2; usage >&2; exit 2 ;;
	esac
	shift
done

if [ -n "${CARGO_TARGET_DIR:-}" ]; then
	case "$CARGO_TARGET_DIR" in
		/*) target_dir=$CARGO_TARGET_DIR ;;
		*) target_dir="$root/$CARGO_TARGET_DIR" ;;
	esac
else
	target_dir="$crate/target"
fi
elfcheck=${R9_ELFCHECK:-$target_dir/debug/r9-elfcheck}

echo "cross_check: building r9-elfcheck"
cargo build --manifest-path "$crate/Cargo.toml"
[ -x "$elfcheck" ] || {
	echo "cross_check: $elfcheck was not built" >&2
	exit 2
}

if [ "$build_rhello" -eq 1 ]; then
	echo "cross_check: building rhello for x86_64 and aarch64"
	(cd "$root" && cargo xtask std --arch x86-64 --program rhello)
	(cd "$root" && cargo xtask std --arch aarch64 --program rhello)
fi

if [ "$build_apex" -eq 1 ]; then
	command -v nix >/dev/null 2>&1 || {
		echo "cross_check: --build-apex needs nix on PATH" >&2
		exit 2
	}
	echo "cross_check: building vendor/apex smoke ELFs"
	nix develop "$root/vendor/apex" -c make -C "$root/vendor/apex" check
fi

status=0
checked=0
set --
for arch in x86_64 aarch64; do
	elf="$root/target/std/$arch/rhello.elf"
	if [ ! -f "$elf" ]; then
		echo "cross_check: $elf is missing; pass --build-rhello" >&2
		status=1
		continue
	fi
	set -- "$@" "$elf"
	checked=$((checked + 1))
done

apex_count=0
if [ -d "$root/vendor/apex/build" ]; then
	apex_list=$(mktemp)
	trap 'rm -f "$apex_list"' EXIT
	find "$root/vendor/apex/build" -type f -name '*.elf' | sort > "$apex_list"
	while IFS= read -r elf; do
		[ -n "$elf" ] || continue
		set -- "$@" "$elf"
		checked=$((checked + 1))
		apex_count=$((apex_count + 1))
	done < "$apex_list"
fi
if [ "$apex_count" -eq 0 ]; then
	if [ "$require_apex" -eq 1 ]; then
		echo "cross_check: no vendor/apex ELF was found; pass --build-apex" >&2
		status=1
	else
		echo "cross_check: no vendor/apex ELF present; skipping APEX half"
	fi
fi

if [ "$checked" -gt 0 ]; then
	if [ "$quiet" -eq 1 ]; then
		"$elfcheck" --deny-warnings --quiet "$@" || status=1
	else
		"$elfcheck" --deny-warnings "$@" || status=1
	fi
fi

if [ "$status" -ne 0 ]; then
	echo "cross_check: FAIL ($checked image(s) checked)" >&2
	exit 1
fi
echo "cross_check: PASS, $checked image(s), zero warnings"
