#!/bin/sh
# The plan9port oracle for the rc lexer's table — 11-07 (D-10).
#
# For every row of lex.tsv whose stdout column is not "-", this runs
#     $PLAN9/bin/rc -c SCRIPT
# and compares stdout byte for byte and the Unix exit status.  The rows
# are the token boundaries a host rc can observe through printed output;
# a boundary that changes nothing printed is pinned by the lexer's host
# tests alone.
#
# rc's own $status is a string on Plan 9 and Harvey ("no match", the
# command's message) and a Unix code in plan9port, so a row that printed
# $status would have to be hand-derived from the donor.  The table has
# none: its exit column is the Unix code observed here.
#
# The oracle: $RC, else $PLAN9/bin/rc, else rc on PATH, else the nix
# store's plan9port.  No oracle is an error (exit 2), never a pass: the
# script does not claim what it did not observe.  PLAN9 is exported from
# RC's prefix when it is not set, because plan9port's rc finds rcmain
# through it.
set -u

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
table=$here/lex.tsv

RC=${RC:-}
if [ -z "$RC" ]; then
	if [ -n "${PLAN9:-}" ] && [ -x "$PLAN9/bin/rc" ]; then
		RC=$PLAN9/bin/rc
	elif command -v rc >/dev/null 2>&1; then
		RC=$(command -v rc)
	else
		for candidate in /nix/store/*-plan9port-*/plan9/bin/rc; do
			if [ -x "$candidate" ]; then
				RC=$candidate
				break
			fi
		done
	fi
fi
if [ -z "$RC" ] || [ ! -x "$RC" ]; then
	echo "oracle: no plan9port rc; set RC=/path/to/plan9/bin/rc or PLAN9=/path/to/plan9" >&2
	exit 2
fi
PLAN9=${PLAN9:-$(dirname "$(dirname "$RC")")}
export PLAN9

work=${TMPDIR:-/tmp}/rc-oracle-$$
trap 'rm -rf "$work"' EXIT INT TERM
mkdir -p "$work" || exit 2

tab=$(printf '\t')
checked=0
passed=0
failed=0
row=0
while IFS=$tab read -r script tokens expected status; do
	row=$((row + 1))
	case $script in
	'' | '#'*) continue ;;
	esac
	if [ -z "${status:-}" ]; then
		echo "oracle: row $row has fewer than four fields" >&2
		failed=$((failed + 1))
		continue
	fi
	if [ "$expected" = "-" ]; then
		continue
	fi
	checked=$((checked + 1))
	printf '%b' "$script" >"$work/script"
	printf '%b' "$expected" >"$work/want"
	"$RC" -c "$(cat "$work/script")" >"$work/got" 2>"$work/err"
	got_status=$?
	if cmp -s "$work/want" "$work/got" &&
		{ [ "$status" = "-" ] || [ "$got_status" -eq "$status" ]; }; then
		passed=$((passed + 1))
	else
		failed=$((failed + 1))
		echo "FAIL row $row: $script" >&2
		echo "  stdout want:" >&2
		od -An -c "$work/want" >&2
		echo "  stdout got:" >&2
		od -An -c "$work/got" >&2
		echo "  status want $status got $got_status" >&2
		if [ -s "$work/err" ]; then
			echo "  stderr:" >&2
			sed 's/^/    /' "$work/err" >&2
		fi
	fi
done <"$table"

echo "oracle: $checked rows checked, $passed passed, $failed failed (rc: $RC)"
[ "$failed" -eq 0 ] || exit 1
