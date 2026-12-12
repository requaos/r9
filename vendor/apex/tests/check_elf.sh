#!/bin/sh
# Check an r9 user ELF against the loader contract STD-K06:
# static ELF64 little-endian ET_EXEC of the requested machine, the
# program header table inside the image, at most sixteen LOADs, each
# with one permission set, page-aligned addresses, the file bytes inside
# the image, no interpreter/dynamic section/TLS, nothing at or above
# USTOP, the entry inside an executable LOAD, and no undefined symbols.
set -eu

arch=${1:?usage: check_elf.sh <x86_64|aarch64> <elf>}
elf=${2:?usage: check_elf.sh <x86_64|aarch64> <elf>}
readelf=${LLVM_READELF:-llvm-readelf}
nm=${LLVM_NM:-llvm-nm}

case "$arch" in
  x86_64) expected_machine="Advanced Micro Devices X86-64" ;;
  aarch64) expected_machine="AArch64" ;;
  *) echo "check_elf: unknown arch $arch" >&2; exit 1 ;;
esac
ustop=0x0000800000000000

if [ ! -f "$elf" ]; then
  echo "check_elf: $elf: no such file" >&2
  exit 1
fi

header=$("$readelf" -hW "$elf")
programs=$("$readelf" -lW "$elf")

echo "$header" | grep -q 'Class:.*ELF64' ||
  { echo "check_elf: not ELF64" >&2; exit 1; }
echo "$header" | grep -q "Data:.*little endian" ||
  { echo "check_elf: not little-endian" >&2; exit 1; }
echo "$header" | grep -q 'Type:.*EXEC' ||
  { echo "check_elf: not ET_EXEC" >&2; exit 1; }
echo "$header" | grep -q 'Version:.*1' ||
  { echo "check_elf: not ELF version 1" >&2; exit 1; }
echo "$header" | grep -q "Machine:.*$expected_machine" ||
  { echo "check_elf: wrong machine (want $expected_machine)" >&2; exit 1; }

entry=$(printf '%s\n' "$header" | sed -n 's/.*Entry point address: *//p' | awk '{print $1}')
phoff=$(printf '%s\n' "$header" | sed -n 's/.*Start of program headers: *//p' | awk '{print $1}')
phentsize=$(printf '%s\n' "$header" | sed -n 's/.*Size of program headers: *//p' | awk '{print $1}')
phnum=$(printf '%s\n' "$header" | sed -n 's/.*Number of program headers: *//p' | awk '{print $1}')

case "$entry" in 0x*) ;; *) echo "check_elf: unparseable entry $entry" >&2; exit 1 ;; esac
case "$phoff" in 0x*|*[0-9]) ;; *) echo "check_elf: unparseable phoff $phoff" >&2; exit 1 ;; esac
case "$phentsize" in ''|*[!0-9]*) echo "check_elf: unparseable phentsize $phentsize" >&2; exit 1 ;; esac
case "$phnum" in ''|*[!0-9]*) echo "check_elf: unparseable phnum $phnum" >&2; exit 1 ;; esac
[ "$entry" != "0x0000000000000000" ] || { echo "check_elf: entry is zero" >&2; exit 1; }
[ "$phentsize" -ge 56 ] || { echo "check_elf: program header shorter than 56 bytes" >&2; exit 1; }
[ "$phnum" -le 64 ] || { echo "check_elf: too many program headers" >&2; exit 1; }

filesize=$(wc -c < "$elf" | tr -d ' ')
case "$phoff" in 0x*) phoff_dec=$((phoff)) ;; *) phoff_dec=$phoff ;; esac
table_end=$((phoff_dec + phnum * phentsize))
[ "$table_end" -le "$filesize" ] ||
  { echo "check_elf: program header table past end of file" >&2; exit 1; }

if printf '%s\n' "$programs" | grep -qE '^  (INTERP|DYNAMIC|TLS)'; then
  echo "check_elf: interpreter, dynamic section, or TLS present" >&2
  exit 1
fi

loads=0
exec_load=0
entry_ok=0
load_file=$(mktemp)
trap 'rm -f "$load_file"' EXIT
printf '%s\n' "$programs" | grep '^  LOAD' > "$load_file" || true
while IFS= read -r line; do
  set -- $line
  # $1 LOAD, $2 offset, $3 vaddr, $4 paddr, $5 filesz, $6 memsz,
  # then the flags (one to three words), then align.
  offset=$(( $2 ))
  vaddr=$(( $3 ))
  filesz=$(( $5 ))
  memsz=$(( $6 ))
  nf=$#
  align=$(eval "printf '%s' \"\${$nf}\"")
  flags=""
  i=7
  while [ "$i" -lt "$nf" ]; do
    eval "flags=\"\$flags\${$i}\""
    i=$((i + 1))
  done

  case "$align" in
    0x1000) ;;
    *) echo "check_elf: LOAD alignment $align is not 0x1000" >&2; exit 1 ;;
  esac

  [ $((vaddr % 0x1000)) -eq 0 ] ||
    { echo "check_elf: LOAD $vaddr is not page-aligned" >&2; exit 1; }
  [ $((offset % 0x1000)) -eq 0 ] ||
    { echo "check_elf: LOAD $offset is not page-aligned" >&2; exit 1; }
  [ $((vaddr + memsz)) -le $((ustop)) ] ||
    { echo "check_elf: LOAD $vaddr reaches USTOP" >&2; exit 1; }
  [ $((offset + filesz)) -le "$filesize" ] ||
    { echo "check_elf: LOAD $offset holds bytes past end of file" >&2; exit 1; }
  [ "$memsz" -gt 0 ] ||
    { echo "check_elf: empty LOAD at $vaddr" >&2; exit 1; }
  [ "$filesz" -le "$memsz" ] ||
    { echo "check_elf: LOAD $vaddr has filesz > memsz" >&2; exit 1; }

  case "$flags" in
    *W*E*|*E*W*) echo "check_elf: writable+executable LOAD $vaddr" >&2; exit 1 ;;
  esac
  case "$flags" in
    RE)
      exec_load=$((exec_load + 1))
      if [ $((entry)) -ge $((vaddr)) ] && [ $((entry)) -lt $((vaddr + memsz)) ]; then
        entry_ok=1
      fi
      ;;
    R) ;;
    RW) ;;
    *) echo "check_elf: unexpected LOAD flags '$flags' at $vaddr" >&2; exit 1 ;;
  esac
  loads=$((loads + 1))
  [ "$loads" -le 16 ] || { echo "check_elf: more than sixteen LOADs" >&2; exit 1; }
  printf 'check_elf: LOAD %-18s %-2s align %s\n' "$vaddr" "$flags" "$align"
done < "$load_file"

loads=$(wc -l < "$load_file" | tr -d ' ')
[ "$loads" -ge 3 ] || { echo "check_elf: expected at least three LOADs, found $loads" >&2; exit 1; }
[ "$exec_load" -ge 1 ] || { echo "check_elf: no executable LOAD" >&2; exit 1; }
[ "$entry_ok" -eq 1 ] || { echo "check_elf: entry not inside an executable LOAD" >&2; exit 1; }

if "$nm" -u "$elf" 2>/dev/null | grep -q .; then
  echo "check_elf: undefined symbols remain:" >&2
  "$nm" -u "$elf" >&2
  exit 1
fi

echo "check_elf: $arch $elf: static ELF64 ET_EXEC, $loads LOADs, no undefined symbols, clean"
