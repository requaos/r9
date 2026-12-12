#!/bin/sh
# Check that libapex.a carries the Phase 15 C and C++ surface.
set -eu

arch=${1:?usage: check_symbols.sh <x86_64|aarch64> <libapex.a>}
lib=${2:?usage: check_symbols.sh <x86_64|aarch64> <libapex.a>}
nm=${LLVM_NM:-llvm-nm}

[ -f "$lib" ] || { echo "check_symbols: $lib: no such file" >&2; exit 1; }

syms=$(mktemp)
trap 'rm -f "$syms"' EXIT
"$nm" -g --defined-only "$lib" 2>/dev/null | awk 'NF >= 2 { print $NF }' | sort -u > "$syms"

required="
_start _exits errno errstr
memcpy memmove memset memcmp strlen strcmp strncmp strchr strstr
malloc calloc realloc free atoi strtol qsort abort exit
open create __read __write pread pwrite __close lseek __pipe __dup getcwd __chdir
__open
printf snprintf fprintf fopen fread fwrite fclose
r9_segattach segfree segdetach
convM2D convD2M sizeD2M
_Znwm _ZdlPv __cxa_pure_virtual
"
case "$arch" in
  aarch64) required="$required __addtf3 __multf3 __eqtf2 __trunctfdf2" ;;
  x86_64) ;;
  *) echo "check_symbols: unknown arch $arch" >&2; exit 1 ;;
esac

missing=""
for sym in $required; do
  grep -qx "$sym" "$syms" || missing="$missing $sym"
done
[ -z "$missing" ] || { echo "check_symbols: $lib misses:$missing" >&2; exit 1; }

echo "check_symbols: $arch $lib: C, C++ and r9 seam symbols present"
