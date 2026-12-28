#!/bin/sh
# Validate installer documentation and acceptance/negative fixture structure.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

fail() {
    echo "validate-fixtures: FAIL: $*" >&2
    exit 1
}

require_file() {
    [ -f "$1" ] || fail "missing required file: $1"
}

require_exec() {
    require_file "$1"
    [ -x "$1" ] || fail "script is not executable: $1"
}

require_phrase() {
    require_file "$1"
    grep -F -e "$2" "$1" >/dev/null 2>&1 || fail "$1 must contain: $2"
}

for file in \
    docs/installer/README.md \
    docs/installer/networking-and-remote-packages.md \
    docs/installer/destructive-reset.md \
    docs/installer/mesh-enrollment-and-r9term.md \
    docs/installer/acceptance.md \
    gates/installer/README.md \
    gates/installer/host-checks.sh \
    gates/installer/composed-checks.sh \
    gates/installer/validate-fixtures.sh \
    xtask/fixtures/installer/acceptance-checklist.tsv \
    xtask/fixtures/installer/negative-matrix.tsv
do
    require_file "$file"
done

require_exec gates/installer/host-checks.sh
require_exec gates/installer/composed-checks.sh
require_exec gates/installer/validate-fixtures.sh

require_phrase docs/installer/README.md "Factory installer — erases node on apply"
require_phrase docs/installer/README.md "gen-0000"
require_phrase docs/installer/README.md "install-complete"
require_phrase docs/installer/README.md "Full installer"
require_phrase docs/installer/README.md "Tiny installer"
require_phrase docs/installer/README.md "Step 1 — Welcome and reset warning"
require_phrase docs/installer/README.md "Step 9 — Destructive confirmation and apply"
require_phrase docs/installer/README.md "ERASE"
require_phrase docs/installer/README.md "startupWindows"
require_phrase docs/installer/README.md "r9-rebuild install"
require_phrase docs/installer/README.md "r9-rebuild switch"
require_phrase docs/installer/README.md "r9-rebuild rollback"
require_phrase docs/installer/README.md "Deselecting this program also deselects services A and B. Continue?"
require_phrase docs/installer/README.md "Nine wizard steps"
require_phrase docs/installer/README.md "meshsetup"
require_phrase docs/installer/README.md "R9PKG01"
require_phrase docs/installer/README.md "hardware-pending"

require_phrase docs/installer/networking-and-remote-packages.md "stateful DHCPv6"
require_phrase docs/installer/networking-and-remote-packages.md "SLAAC/RA"
require_phrase docs/installer/networking-and-remote-packages.md "R9PKG01"
require_phrase docs/installer/networking-and-remote-packages.md "BLAKE3"
require_phrase docs/installer/networking-and-remote-packages.md "trust root"
require_phrase docs/installer/networking-and-remote-packages.md "atomic resumable cache"
require_phrase docs/installer/networking-and-remote-packages.md "credentials"
require_phrase docs/installer/networking-and-remote-packages.md "Pre-erasure guarantee"

require_phrase docs/installer/destructive-reset.md "Complete NVRAM region"
require_phrase docs/installer/destructive-reset.md "4 MiB"
require_phrase docs/installer/destructive-reset.md "cannot revoke"
require_phrase docs/installer/destructive-reset.md "gen-0000"
require_phrase docs/installer/destructive-reset.md "adoption or upgrade flow"
require_phrase docs/installer/destructive-reset.md "activation"

require_phrase docs/installer/mesh-enrollment-and-r9term.md "meshsetup"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "r9term-desktop enroll --name"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "SAS"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "Client private keys never leave the client."
require_phrase docs/installer/mesh-enrollment-and-r9term.md "glenda.r9"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "Create versus join domain"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "--profile"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "enrolled profile"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "meshsetup activate"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "stale"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "0600"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "0700"
require_phrase docs/installer/mesh-enrollment-and-r9term.md "QR"

require_phrase docs/installer/acceptance.md "hardware-pending"
require_phrase docs/installer/acceptance.md "negative"
require_phrase docs/installer/acceptance.md "bare-metal"
require_phrase docs/installer/acceptance.md "N38"
require_phrase docs/installer/acceptance.md "A31"

acceptance=xtask/fixtures/installer/acceptance-checklist.tsv
negative=xtask/fixtures/installer/negative-matrix.tsv

awk -F '\t' '
BEGIN {
    bad = 0
    count = 0
}
NR == 1 {
    if (NF != 7 || $1 != "id" || $2 != "plane" || $3 != "scope" || $4 != "check" || $5 != "procedure" || $6 != "expected_evidence" || $7 != "status") {
        print "validate-fixtures: acceptance-checklist.tsv has an unexpected header" > "/dev/stderr"
        bad = 1
    }
    next
}
{
    if (NF != 7) {
        printf "validate-fixtures: acceptance row %d has %d fields, expected 7\n", NR, NF > "/dev/stderr"
        bad = 1
    }
    id = $1
    plane = $2
    scope = $3
    status = $7
    if (id == "" || (id in seen)) {
        printf "validate-fixtures: acceptance duplicate/empty id at line %d: %s\n", NR, id > "/dev/stderr"
        bad = 1
    }
    seen[id] = 1
    if (plane != "host" && plane != "composed" && plane != "bare-metal") {
        printf "validate-fixtures: acceptance %s has invalid plane %s\n", id, plane > "/dev/stderr"
        bad = 1
    }
    if (status != "automated" && status != "pending-integration" && status != "pending-hardware") {
        printf "validate-fixtures: acceptance %s has invalid status %s\n", id, status > "/dev/stderr"
        bad = 1
    }
    if (plane == "host" && status != "automated") {
        printf "validate-fixtures: acceptance %s host row must be automated\n", id > "/dev/stderr"
        bad = 1
    }
    if (plane == "composed" && status != "pending-integration") {
        printf "validate-fixtures: acceptance %s composed row must be pending-integration\n", id > "/dev/stderr"
        bad = 1
    }
    if (plane == "bare-metal" && status != "pending-hardware") {
        printf "validate-fixtures: acceptance %s bare-metal row must be pending-hardware\n", id > "/dev/stderr"
        bad = 1
    }
    if ($4 == "" || $5 == "" || $6 == "") {
        printf "validate-fixtures: acceptance %s has an empty required field\n", id > "/dev/stderr"
        bad = 1
    }
    scopes[scope] = 1
    count++
}
END {
    split("first-boot factory-reset remote-packages networking gui-layout mesh-enrollment", required, " ")
    for (i in required) {
        if (!(required[i] in scopes)) {
            printf "validate-fixtures: acceptance checklist missing scope %s\n", required[i] > "/dev/stderr"
            bad = 1
        }
    }
    if (count < 20) {
        printf "validate-fixtures: acceptance checklist has only %d rows\n", count > "/dev/stderr"
        bad = 1
    }
    exit bad
}
' "$acceptance" || fail "acceptance checklist fixture validation failed"

awk -F '\t' '
BEGIN {
    bad = 0
    count = 0
}
NR == 1 {
    if (NF != 6 || $1 != "id" || $2 != "area" || $3 != "condition" || $4 != "expected" || $5 != "preservation_or_recovery" || $6 != "evidence") {
        print "validate-fixtures: negative-matrix.tsv has an unexpected header" > "/dev/stderr"
        bad = 1
    }
    next
}
{
    if (NF != 6) {
        printf "validate-fixtures: negative row %d has %d fields, expected 6\n", NR, NF > "/dev/stderr"
        bad = 1
    }
    id = $1
    area = $2
    if (id == "" || (id in seen)) {
        printf "validate-fixtures: negative duplicate/empty id at line %d: %s\n", NR, id > "/dev/stderr"
        bad = 1
    }
    seen[id] = 1
    if ($3 == "" || $4 == "" || $5 == "" || $6 == "") {
        printf "validate-fixtures: negative %s has an empty required field\n", id > "/dev/stderr"
        bad = 1
    }
    areas[area] = 1
    count++
}
END {
    split("first-boot factory-reset remote-packages networking mesh-enrollment gui-layout", required, " ")
    for (i in required) {
        if (!(required[i] in areas)) {
            printf "validate-fixtures: negative matrix missing area %s\n", required[i] > "/dev/stderr"
            bad = 1
        }
    }
    if (count < 30) {
        printf "validate-fixtures: negative matrix has only %d rows\n", count > "/dev/stderr"
        bad = 1
    }
    exit bad
}
' "$negative" || fail "negative matrix fixture validation failed"

for id in $(awk -F '\t' 'NR > 1 { print $1 }' "$acceptance"); do
    grep -F -e "$id" docs/installer/acceptance.md >/dev/null 2>&1 \
        || fail "acceptance id $id missing from docs/installer/acceptance.md"
done

for id in $(awk -F '\t' 'NR > 1 { print $1 }' "$negative"); do
    grep -F -e "$id" docs/installer/acceptance.md >/dev/null 2>&1 \
        || fail "negative id $id missing from docs/installer/acceptance.md"
done

echo "validate-fixtures: PASS"
