#!/usr/bin/env bash
# Fresh canonical fixtures for the two-guest Fossil-root certified export gate.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/mesh-fossil-export-a64}"
R9_VM="${R9_VM:-r9-vm}"
if [ -z "${R9_ACCEL:-}" ]; then
    if [ "$(uname -s)" = Darwin ]; then R9_ACCEL=hvf; else R9_ACCEL=tcg; fi
fi
export R9_ACCEL
err() { echo "error: $*" >&2; exit 1; }
[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT is not an r9 checkout"
mkdir -p "$R9_GATE_OUT"

echo "== step 1/2: generating canonical domain, profiles, publication, and successor"
DOMCTL_DIR="$R9_ROOT/sys/src/libstd_r9/examples/domctl"
( cd "$DOMCTL_DIR" && cargo build --quiet ) || err "host domctl build failed"
DOMCTL="$DOMCTL_DIR/target/debug/domctl"
[ -x "$DOMCTL" ] || err "$DOMCTL missing"
MESHSETUP_DIR="$R9_ROOT/sys/src/libstd_r9/examples/meshsetup"
( cd "$MESHSETUP_DIR" && cargo build --quiet ) || err "host meshsetup build failed"
MESHSETUP="$MESHSETUP_DIR/target/debug/meshsetup"
[ -x "$MESHSETUP" ] || err "$MESHSETUP missing"
KEYS="$R9_GATE_OUT/keys"
rm -rf "$KEYS"
mkdir -p "$KEYS"
chmod 700 "$KEYS"
(od -An -N 32 -tx1 /dev/urandom | tr -d ' \n'; printf '\n') > "$KEYS/meshsetup.pw"
chmod 600 "$KEYS/meshsetup.pw"
"$MESHSETUP" create --root "$KEYS/mesh" --domain mesh --user glenda --uid 1001 \
    --groups 0,import --address 127.0.0.1 --port 17010 \
    --password-file "$KEYS/meshsetup.pw" --stage-only --no-start-cpusrv \
    > "$KEYS/create.out" || err "meshsetup create failed"
MESH_STATE="$KEYS/mesh/adm/mesh/mesh"
[ -f "$MESH_STATE/state" ] || err "canonical mesh state missing"
CA_PUB=$(sed -n 's/^\([0-9a-f]*\)$/\1/p' "$MESH_STATE/ca.pub")
MESH_ISSUER=$(sed -n 's/^issuer=//p' "$MESH_STATE/state")
MESH_KID=$(sed -n 's/^kid=//p' "$MESH_STATE/state")
MESH_EPOCH=$(sed -n 's/^epoch=//p' "$MESH_STATE/state")
ANODE=$(sed -n 's/^server_node=//p' "$MESH_STATE/state")
[ -n "$CA_PUB" ] && [ -n "$MESH_ISSUER" ] && [ -n "$ANODE" ] \
    || err "meshsetup create output did not parse"
R9_DRIVER_FIXTURES="$R9_ROOT/gates/mesh/driver-fixtures.sh"
# shellcheck source=gates/mesh/driver-shell.sh
# shellcheck disable=SC1091
source "$R9_ROOT/gates/mesh/driver-shell.sh"
r9_driver_client b1 owner glenda 1001 0,import || err "owner invite failed"
r9_driver_client b2 bob bob 1002 0,3,import || err "auditor invite failed"
r9_driver_client b3 eve eve 1003 0,import || err "denied invite failed"
cp "$MESH_STATE/users" "$KEYS/users"
cp "$MESH_STATE/users.sig" "$KEYS/users.sig"
od -An -v -tx1 "$KEYS/users" | tr -d ' \n' > "$KEYS/users.hex"
od -An -v -tx1 "$KEYS/users.sig" | tr -d ' \n' > "$KEYS/users.sig.hex"
"$DOMCTL" rbac compile --dom mesh --nix "$R9_ROOT/gates/mesh/rbac-telemetry.nix" \
    --out "$KEYS/rbac.policy" --key "$MESH_STATE/ca.key" --issuer "$MESH_ISSUER" \
    --kid "$MESH_KID" --epoch "$MESH_EPOCH" \
    --users "$KEYS/users" --users-sig "$KEYS/users.sig" >/dev/null \
    || err "rbac policy compile failed"
od -An -v -tx1 "$KEYS/rbac.policy" | tr -d ' \n' > "$KEYS/rbac1.hex"
"$R9_DRIVER_FIXTURES" stage "$MESH_STATE" "$KEYS/rbac.policy" "$KEYS/driver" \
    || err "protected-profile/publication fixture packaging failed"
"$DOMCTL" rbac compile --dom mesh --nix "$R9_ROOT/gates/mesh/rbac-telemetry-requota.nix" \
    --out "$KEYS/rbac.policy" --key "$MESH_STATE/ca.key" --issuer "$MESH_ISSUER" \
    --kid "$MESH_KID" --epoch "$MESH_EPOCH" \
    --users "$KEYS/users" --users-sig "$KEYS/users.sig" >/dev/null \
    || err "rbac requota policy compile failed"
"$R9_DRIVER_FIXTURES" successor "$MESH_STATE" "$KEYS/rbac.policy" "$KEYS/driver" \
    || err "successor publication/receipt generation failed"
for rc in "$KEYS"/driver/export-b*.rc; do
    [ -f "$rc" ] || continue
    sed -e 's#/mesh/publication/server#/tmp/publication/server#g' \
        -e 's#/mesh/receipt#/tmp/receipt#g' "$rc" > "$rc.tmp"
    mv "$rc.tmp" "$rc"
done
od -An -v -tx1 "$KEYS/rbac.policy" | tr -d ' \n' > "$KEYS/rbac2.hex"
[ -s "$KEYS/rbac1.hex" ] && [ -s "$KEYS/rbac2.hex" ] || err "rbac policy hex missing"

python3 - "$KEYS/driver" "$R9_GATE_OUT/files.nix" <<'PY'
import json
import os
import sys
root, out = sys.argv[1:]
entries = []
for base, dirs, files in os.walk(root):
    dirs.sort()
    for name in sorted(files):
        path = os.path.join(base, name)
        rel = os.path.relpath(path, root)
        entries.append((f"mesh/{rel}", os.path.abspath(path)))
with open(out, "w") as fh:
    fh.write("{\n")
    for dest, source in entries:
        fh.write(f"  {json.dumps(dest)} = {json.dumps(source)};\n")
    fh.write("}\n")
PY

echo "== step 2/2: booting Fossil-root exporter and probe guest"
export R9_GATE_OUT R9_FOSSIL_EXPORT_FILES="$R9_GATE_OUT/files.nix"
export R9_A_NODE="$ANODE" R9_A_POLICY_KEY="$CA_PUB"
export R9_A_POLICY_HEX="$KEYS/rbac1.hex" R9_A_POLICY2_HEX="$KEYS/rbac2.hex"
export R9_A_USERS_HEX="$KEYS/users.hex" R9_A_USERS_SIG_HEX="$KEYS/users.sig.hex"
exec "$R9_VM" "$R9_ROOT/gates/nix/mesh-fossil-export-a64.nix" "$@"
