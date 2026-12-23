#!/usr/bin/env bash
# Host check for the pinned Panthor Mali CSF firmware packaging.
# Set FW_BIN to a downloaded mali_csffw.bin to verify it as well.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

FW_SHA256=a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b
FW_SRI="sha256-onhH6hH477MTY0DDuoqrQTriUUXutKf2T/Xt2CmiQFs="
FW_SIZE=282624
LICENCE_SHA256=ebedc86d1767186a66dcb59ce8dcb97c5fd9ac10de2adaacad226714e4712f6d

fail() {
  echo "mali-firmware-check: FAIL: $*" >&2
  exit 1
}

pass() {
  echo "mali-firmware-check: ok: $*"
}

hash_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    fail "neither sha256sum nor shasum found"
  fi
}

check_sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c firmware/mali/mali_csffw.sha256
  else
    shasum -a 256 -c firmware/mali/mali_csffw.sha256
  fi
}

[ -f firmware/mali/mali_csffw.sha256 ] || fail "missing firmware/mali/mali_csffw.sha256"
[ "$(wc -l < firmware/mali/mali_csffw.sha256 | tr -d ' ')" = 1 ] \
  || fail "firmware/mali/mali_csffw.sha256 must contain exactly one entry"
grep -Fxq "$FW_SHA256  firmware/mali/mali_csffw.bin" firmware/mali/mali_csffw.sha256 \
  || fail "sha256 file does not pin $FW_SHA256 for firmware/mali/mali_csffw.bin"
pass "sha256 file pins the expected hash in sha256sum -c format"

[ -f firmware/mali/LICENCE.mali_csffw ] || fail "missing firmware/mali/LICENCE.mali_csffw"
[ "$(hash_file firmware/mali/LICENCE.mali_csffw)" = "$LICENCE_SHA256" ] \
  || fail "firmware/mali/LICENCE.mali_csffw does not match the published EULA hash"
[ "$(head -n 1 firmware/mali/LICENCE.mali_csffw)" = "Copyright 2023 Arm Ltd." ] \
  || fail "EULA does not start with the Arm 2023 copyright line"
grep -Fq "END USER LICENCE AGREEMENT FOR THE MALI FIRMWARE" firmware/mali/LICENCE.mali_csffw \
  || fail "EULA title is missing"
grep -Fq "8. GENERAL." firmware/mali/LICENCE.mali_csffw \
  || fail "EULA appears truncated (missing clause 8)"
pass "Arm EULA is complete and byte-pinned ($LICENCE_SHA256)"

[ -f firmware/mali/README.md ] || fail "missing firmware/mali/README.md"
for needle in \
  "arm/mali/arch10.8/mali_csffw.bin" \
  "$FW_SHA256" \
  "$FW_SIZE" \
  "LICENCE.mali_csffw" \
  "Panthor"; do
  grep -Fq "$needle" firmware/mali/README.md || fail "README.md lacks '$needle'"
done
pass "firmware README records source, path, size, hash and EULA"

[ -f nix/firmware/mali-csffw.nix ] || fail "missing nix/firmware/mali-csffw.nix"
for needle in \
  "$FW_SRI" \
  "https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/arm/mali/arch10.8/mali_csffw.bin" \
  "lib/firmware/arm/mali/arch10.8/mali_csffw.bin" \
  "share/licenses/mali_csffw/LICENCE.mali_csffw" \
  "firmware/mali/LICENCE.mali_csffw"; do
  grep -Fq "$needle" nix/firmware/mali-csffw.nix || fail "mali-csffw.nix lacks '$needle'"
done
if grep -Eq 'libmali|librknnrt' nix/firmware/mali-csffw.nix; then
  fail "mali-csffw.nix must not reference libmali or librknnrt"
fi
pass "Nix derivation pins the firmware hash and installs firmware plus EULA"

grep -Fq "mali-csffw = import ./nix/firmware/mali-csffw.nix" flake.nix \
  || fail "flake.nix does not expose packages.<system>.mali-csffw"
pass "flake exposes mali-csffw"

[ -f THIRD_PARTY_LICENSES.md ] || fail "missing THIRD_PARTY_LICENSES.md"
for needle in \
  "mali_csffw.bin" \
  "$FW_SHA256" \
  "firmware/mali/LICENCE.mali_csffw" \
  "no bundled \`libmali\` or \`librknnrt\`"; do
  grep -Fq "$needle" THIRD_PARTY_LICENSES.md || fail "THIRD_PARTY_LICENSES.md lacks '$needle'"
done
grep -Fq "<!-- BEGIN GENERATED LICENCE INVENTORY: audit_licenses.py -->" THIRD_PARTY_LICENSES.md \
  || fail "THIRD_PARTY_LICENSES.md lost its generated-inventory start marker"
grep -Fq "<!-- END GENERATED LICENCE INVENTORY: audit_licenses.py -->" THIRD_PARTY_LICENSES.md \
  || fail "THIRD_PARTY_LICENSES.md lost its generated-inventory end marker"
pass "THIRD_PARTY_LICENSES.md records the firmware, hash and EULA"

if [ -n "${FW_BIN:-}" ]; then
  [ -f "$FW_BIN" ] || fail "FW_BIN does not exist: $FW_BIN"
  [ "$(hash_file "$FW_BIN")" = "$FW_SHA256" ] || fail "downloaded firmware hash mismatch"
  [ "$(wc -c < "$FW_BIN" | tr -d ' ')" = "$FW_SIZE" ] || fail "downloaded firmware size mismatch"
  pass "downloaded firmware matches pinned hash and size ($FW_SIZE bytes)"
fi

if [ -f firmware/mali/mali_csffw.bin ]; then
  check_sha256_file
  [ "$(wc -c < firmware/mali/mali_csffw.bin | tr -d ' ')" = "$FW_SIZE" ] \
    || fail "firmware/mali/mali_csffw.bin size mismatch"
  pass "firmware/mali/mali_csffw.bin verifies with sha256sum -c"
else
  echo "mali-firmware-check: note: no local firmware copy at firmware/mali/mali_csffw.bin; skipped sha256sum -c"
fi
