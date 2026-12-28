#!/usr/bin/env bash
# Generate fresh canonical export/rexec gate fixtures (authority pin, witness,
# server/client/parent/import-only credentials, signed policy timeline,
# witnessed revocation receipts, profiles and private keyblobs) under <out>/is4/.
# Secrets are generated at run time into the private output directory; nothing
# is printed to stdout/stderr or written to Nix/argv/docs.
#
# usage: gates/mesh/canonical-export-rexec-fixtures.sh <r9-root> <out-dir> [domain]
set -euo pipefail
R9_ROOT="${1:-${R9_ROOT:-$PWD}}"
OUT="${2:?usage: canonical-export-rexec-fixtures.sh <r9-root> <out-dir> [domain]}"
DOMAIN="${3:-canonical.r9}"

if [ ! -f "$R9_ROOT/Cargo.toml" ]; then
    echo "canonical-export-rexec-fixtures: $R9_ROOT is not an r9 checkout" >&2
    exit 1
fi
if [ -e "$OUT/is4" ]; then
    echo "canonical-export-rexec-fixtures: $OUT/is4 already exists" >&2
    exit 1
fi
mkdir -p "$OUT"
chmod 700 "$OUT"
TARGET_DIR="${CARGO_TARGET_DIR:-$R9_ROOT/target/canonical-export-rexec-fixtures}"
CARGO_TARGET_DIR="$TARGET_DIR" cargo run --quiet --locked \
    --manifest-path "$R9_ROOT/gates/mesh/canonical-export-rexec-fixtures/Cargo.toml" \
    -- init "$OUT" "$DOMAIN"

is4="$OUT/is4"
for f in \
    witness.pub node.digest meta.rc \
    profiles/server.conf profiles/ada.conf profiles/parent.conf \
    profiles/ada-import.conf profiles/imp.conf \
    keys/server.keyblob keys/ada.keyblob keys/parent.keyblob \
    keys/ada-import.keyblob keys/imp.keyblob \
    receipts/initial.ack receipts/successor-demote.ack \
    receipts/successor-quota.ack receipts/revocation-leaf.ack \
    receipts/revocation-parent.ack receipts/revocation-uid.ack; do
    [ -s "$is4/$f" ] || { echo "canonical-export-rexec-fixtures: missing $is4/$f" >&2; exit 1; }
done
[ "$(wc -c < "$is4/witness.pub" | tr -d ' ')" = 32 ] || {
    echo "canonical-export-rexec-fixtures: witness.pub is not 32 bytes" >&2; exit 1; }
[ "$(wc -c < "$is4/node.digest" | tr -d ' ')" = 32 ] || {
    echo "canonical-export-rexec-fixtures: node.digest is not 32 bytes" >&2; exit 1; }
for ack in "$is4"/receipts/*.ack; do
    [ "$(wc -c < "$ack" | tr -d ' ')" = 407 ] || {
        echo "canonical-export-rexec-fixtures: $ack is not 407 bytes" >&2; exit 1; }
done
for f in "$is4"/profiles/*.conf; do
    if grep -Eq 'factotum_rpc=|required_groups=|capuse|export-v2|mount-v2|crl=' "$f"; then
        echo "canonical-export-rexec-fixtures: stale field in $f" >&2
        exit 1
    fi
done
for role in base ada ada_import parent imp; do
    d="$is4/publication/initial/$role"
    [ -s "$d/users" ] && [ -s "$d/users.sig" ] && [ -s "$d/policy" ] && \
        [ -s "$d/current.crl" ] && [ -s "$d/node.cred" ] || {
        echo "canonical-export-rexec-fixtures: incomplete snapshot $d" >&2; exit 1; }
    [ "$role" = base ] || [ -s "$d/user.cred" ] || {
        echo "canonical-export-rexec-fixtures: missing $d/user.cred" >&2; exit 1; }
done
echo "canonical-export-rexec-fixtures: ok — canonical timeline, profiles and Witness receipts staged under $is4"
