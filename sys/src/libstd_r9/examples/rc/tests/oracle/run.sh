#!/bin/sh
# The plan9port oracle for rc's tables — 11-07 (the lexer, D-10),
# 11-08 (the grammar) and 11-09 (expansion and globbing).
#
# For every row of every *.tsv beside this script whose stdout column is
# not "-", this runs
#     $PLAN9/bin/rc -c SCRIPT
# and compares stdout byte for byte and the Unix exit status.  A row with
# stdout "-" and exit "nonzero" is a rejection: it runs too, and only the
# fact of failure is compared, because plan9port's error text differs from
# the donor's and its status is a Unix code.
#
# rc's own $status is a string on Plan 9 and Harvey ("no match", the
# command's message) and a Unix code in plan9port, so a row that printed
# $status would have to be hand-derived from the donor.  No table does:
# an exit column is the Unix code observed here.
#
# The columns are the same four in both tables:
#   script   the input, with \n \t \\ and \0ddd escapes (printf %b)
#   witness  the host test's expected reading (tokens, or parses ok/err);
#            this script does not read it
#   stdout   the bytes plan9port's rc -c prints, or - (EMPTY is empty
#            output; a tab-separated empty field does not survive IFS)
#   exit     its Unix exit status, "-" for any, "nonzero" for a rejection
#
# The oracle: $RC, else $PLAN9/bin/rc, else rc on PATH, else the nix
# store's plan9port.  No oracle is an error (exit 2), never a pass: the
# script does not claim what it did not observe.  PLAN9 is exported from
# RC's prefix when it is not set, because plan9port's rc finds rcmain
# through it.
set -u

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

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
for table in "$here"/*.tsv; do
	[ -f "$table" ] || continue
	name=$(basename "$table")
	rows=0
	row=0
	while IFS=$tab read -r script witness expected status; do
		row=$((row + 1))
		case $script in
		'' | '#'*) continue ;;
		esac
		if [ -z "${status:-}" ]; then
			echo "oracle: $name row $row has fewer than four fields" >&2
			failed=$((failed + 1))
			continue
		fi
		if [ "$expected" = "-" ] && [ "$status" != nonzero ]; then
			continue
		fi
		checked=$((checked + 1))
		rows=$((rows + 1))
		printf '%b' "$script" >"$work/script"
		if [ "$expected" = EMPTY ]; then
			expected=''
		fi
		printf '%b' "$expected" >"$work/want"
		"$RC" -c "$(cat "$work/script")" >"$work/got" 2>"$work/err"
		got_status=$?
		ok=0
		if [ "$status" = nonzero ]; then
			[ "$got_status" -ne 0 ] && [ "$expected" = "-" ] && ok=1
		elif cmp -s "$work/want" "$work/got" &&
			{ [ "$status" = "-" ] || [ "$got_status" -eq "$status" ]; }; then
			ok=1
		fi
		if [ "$ok" -eq 1 ]; then
			passed=$((passed + 1))
		else
			failed=$((failed + 1))
			echo "FAIL $name row $row: $script" >&2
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
	echo "oracle: $name: $rows rows checked"
done

echo "oracle: $checked rows checked, $passed passed, $failed failed (rc: $RC)"
[ "$failed" -eq 0 ] || exit 1
