#!/usr/bin/env bash
# Regenerate src/memgeom/golden.txt from Harvey's own libmemdraw C.
# Usage: memgeom-golden/regen.sh [HARVEY_ROOT]   (default ~/code/harvey)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
harvey=${1:-$HOME/code/harvey}
src=$harvey/sys/src
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$src"/libmemdraw/{line,fillpoly,ellipse,arc,poly}.c "$src"/libdraw/icossin{,2}.c \
	"$src"/libc/port/qsort.c "$here"/harness.c "$work"/
cc -std=gnu99 -w -I "$here/inc" -o "$work/harness" "$work"/*.c
# The handwritten cases, then 600 seeded random ones.
{ cat "$here/cases.txt"; python3 "$here/gen.py" 2026 600; } | "$work/harness" |
	sed 's/^[xy]scan: fill to infinity//' > "$here/../src/memgeom/golden.txt"
wc -l "$here/../src/memgeom/golden.txt"
