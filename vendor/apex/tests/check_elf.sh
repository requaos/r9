#!/bin/sh
# Check an r9 user ELF against the loader contract STD-K06:
# static ET_EXEC, ELF64 little-endian, at most sixteen LOADs, each with
# one permission set and page-aligned addresses, no interpreter/dynamic
# section, and nothing above USTOP.
set -eu

arch=${1:?usage: check_elf.sh <x86_64|aarch64> <elf>}
elf=${2:?usage: check_elf.sh <x86_64|aarch64> <elf>}
readelf=${LLVM_READELF:-llvm-readelf}

case "$arch" in
  x86_64) expected_machine="Advanced Micro Devices X86-64"; ustop=0x0000800000000000 ;;
  aarch64) expected_machine="AArch64"; ustop=0x0000800000000000 ;;
  *) echo "check_elf: unknown arch $arch" >&2; exit 1 ;;
esac

header=$("$readelf" -hW "$elf")
programs=$("$readelf" -lW "$elf")

echo "$header" | grep -q 'Class:.*ELF64' ||
  { echo "check_elf: not ELF64" >&2; exit 1; }
echo "$header" | grep -q "Data:.*little endian" ||
  { echo "check_elf: not little-endian" >&2; exit 1; }
echo "$header" | grep -q 'Type:.*EXEC' ||
  { echo "check_elf: not ET_EXEC" >&2; exit 1; }
echo "$header" | grep -q "Machine:.*$expected_machine" ||
  { echo "check_elf: wrong machine (want $expected_machine)" >&2; exit 1; }

if echo "$programs" | grep -qE '^  (INTERP|DYNAMIC)'; then
  echo "check_elf: interpreter or dynamic section present" >&2
  exit 1
fi

loads=0
rx=0
r=0
rw=0
load_file=$(mktemp)
trap 'rm -f "$load_file"' EXIT
echo "$programs" | grep '^  LOAD' > "$load_file"
while IFS= read -r line; do
  set -- $line
  # $1 LOAD, $2 offset, $3 vaddr, $4 paddr, $5 filesz, $6 memsz,
  # then the flags (one to three characters with spaces), then align.
  vaddr=$3
  align=$(printf '%s\n' "$line" | awk '{print $NF}')
  flags=$(printf '%s\n' "$line" | awk '{s=""; for (i=7; i<NF; i++) s=s $i; print s}')
  case "$align" in
    0x1000) ;;
    *) echo "check_elf: LOAD alignment $align is not 0x1000" >&2; exit 1 ;;
  esac
  case "$vaddr" in
    0x*) ;;
    *) echo "check_elf: unparseable LOAD vaddr $vaddr" >&2; exit 1 ;;
  esac
  if [ $((vaddr % 0x1000)) -ne 0 ]; then
    echo "check_elf: LOAD $vaddr is not page-aligned" >&2
    exit 1
  fi
  if [ $((vaddr)) -ge $((ustop)) ]; then
    echo "check_elf: LOAD $vaddr is at or above USTOP" >&2
    exit 1
  fi
  case "$flags" in
    *W*E*|*E*W*) echo "check_elf: writable+executable LOAD $vaddr" >&2; exit 1 ;;
  esac
  case "$flags" in
    RE) rx=$((rx + 1)) ;;
    R) r=$((r + 1)) ;;
    RW) rw=$((rw + 1)) ;;
    *) echo "check_elf: unexpected LOAD flags '$flags' at $vaddr" >&2; exit 1 ;;
  esac
  loads=$((loads + 1))
  if [ "$loads" -gt 16 ]; then
    echo "check_elf: more than sixteen LOADs" >&2
    exit 1
  fi
  printf 'check_elf: LOAD %-18s %s align %s\n' "$vaddr" "$flags" "$align"
done < "$load_file"

loads=$(wc -l < "$load_file" | tr -d ' ')
if [ "$loads" -lt 3 ]; then
  echo "check_elf: expected at least three LOADs, found $loads" >&2
  exit 1
fi
for want in 'R E' 'R' 'RW'; do
  echo "$programs" | grep '^  LOAD' | grep -q " $want " ||
    { echo "check_elf: missing a LOAD with flags $want" >&2; exit 1; }
done

echo "check_elf: $arch $elf: static ELF64 ET_EXEC, $loads LOADs, clean"
