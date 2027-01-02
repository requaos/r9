#!/usr/bin/env bash
# Run the two required fresh x86_64 KVM captures on a native x86_64 Linux
# host with /dev/kvm.  No TCG or host/model substitution is performed.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
[ "$(uname -s)" = Linux ] || { echo "certified-live-swap-x64-run: native Linux required (got $(uname -s))" >&2; exit 1; }
[ "$(uname -m)" = x86_64 ] || { echo "certified-live-swap-x64-run: native x86_64 required (got $(uname -m))" >&2; exit 1; }
if [ ! -r /dev/kvm ] || [ ! -w /dev/kvm ]; then
    echo "certified-live-swap-x64-run: /dev/kvm missing or not readable/writable — native x86_64 Linux KVM venue required" >&2
    exit 1
fi
command -v nix >/dev/null 2>&1 || { echo "certified-live-swap-x64-run: nix not in PATH" >&2; exit 1; }
for tag in x1 x2; do
    out="/tmp/r9-cls-$tag"
    log="/tmp/r9-cls-$tag.log"
    rm -rf "$out" "$log"
    echo "== certified-live-swap-x64-run: run $tag -> $out"
    set +e
    R9_ACCEL=kvm R9_GATE_OUT="$out" nix run .#boot-r9-certified-live-swap-x64 > "$log" 2>&1
    rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        echo "certified-live-swap-x64-run: run $tag FAILED (rc=$rc); log tail:" >&2
        tail -80 "$log" >&2 || true
        exit "$rc"
    fi
    grep -q "certified-live-swap-x64 PASS (kvm)" "$log" || {
        echo "certified-live-swap-x64-run: run $tag exited 0 without PASS marker" >&2
        tail -40 "$log" >&2 || true
        exit 1
    }
    ( cd "$out" && find . -maxdepth 1 -type f ! -name 'SHA256SUMS' -print0 \
        | sort -z | xargs -0 sha256sum > SHA256SUMS )
    echo "== certified-live-swap-x64-run: run $tag PASS — captures $out ($out/SHA256SUMS)"
done
echo "certified-live-swap-x64-run: BOTH PASS — /tmp/r9-cls-x1 /tmp/r9-cls-x2"
