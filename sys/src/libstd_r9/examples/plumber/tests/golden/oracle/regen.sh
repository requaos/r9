#!/bin/sh
# Regenerate the golden cases and answers from Harvey's C, compiled for the
# host: regen.sh <harvey-tree> <build-dir>. The build directory gets copies
# of libplumb/mesg.c, libregexp, plumb/{rules,match}.c and the libc pieces
# they need; the one change to them is regcomp.c's shrinking realloc, which
# moves the program on the host and faults in its pointer fixup (it changes
# no match).
set -e
H=$1/sys
B=$2
O=$(cd "$(dirname "$0")" && pwd)
G=$(dirname "$O")
R=$(cd "$G/../../../../../../.." && pwd)
mkdir -p "$B/src" "$B/inc"
cp "$O"/*.c "$O"/*.h "$B"/
cp "$O"/inc/*.h "$B"/inc/
touch "$B/inc/auth.h" "$B/inc/fcall.h"
cp "$H"/include/regexp.h "$H"/include/plumb.h "$B"/inc/
cp "$H"/src/libplumb/mesg.c "$H"/src/libregexp/regcomp.c "$H"/src/libregexp/regexec.c \
	"$H"/src/libregexp/regaux.c "$H"/src/libregexp/regcomp.h "$H"/src/cmd/plumb/rules.c \
	"$H"/src/cmd/plumb/match.c "$H"/src/cmd/plumb/plumber.h "$H"/src/libc/port/cleanname.c \
	"$H"/src/libc/port/tokenize.c "$H"/src/libc/port/rune.c "$H"/src/libc/port/utfrune.c \
	"$H"/src/libc/port/atol.c "$B"/src/
sed -i.orig 's/npp = realloc(pp, size);/npp = pp;/' "$B/src/regcomp.c"
cd "$B"
FL="-std=gnu99 -w -Iinc -g -O0 -fno-strict-aliasing -fcommon -fno-builtin"
LIBC="src/cleanname.c src/tokenize.c src/rune.c src/utfrune.c src/atol.c"
REGEXP="src/regcomp.c src/regexec.c src/regaux.c"
cc $FL -c shim_posix.c -o shim_posix.o
cc $FL -o regoracle regdriver.c $REGEXP $LIBC shim_posix.o
cc $FL -o oracle driver.c shim9.c src/rules.c src/match.c src/mesg.c $REGEXP $LIBC shim_posix.o
python3 -I "$O/gen.py" "$G"
./oracle mesg "$G/mesg.cases" > "$G/mesg.out"
./oracle attr "$G/attr.cases" > "$G/attr.out"
./regoracle "$G/regexp.cases" > "$G/regexp.out"
(cd "$R/xtask/fixtures/root/sys/lib/plumb" && "$B/oracle" rules ../../../usr/glenda/lib/plumbing "$G/basic.cases") > "$G/basic.out"
(cd "$G" && "$B/oracle" rules extra.rules extra.cases) > "$G/extra.out"
(cd "$G" && "$B/oracle" rules bad.rules extra.cases) > "$G/bad.out"
(cd "$G" && "$B/oracle" write write.cases) > "$G/write.out"
cc $FL -o hplumb "$H"/src/cmd/plumb/plumb.c src/mesg.c $LIBC shim_posix.o
P="$G/../../../plumb/tests/golden"
python3 -I "$O/cli.py" "$B/hplumb" "$P/cli.cases" > "$P/cli.out"
