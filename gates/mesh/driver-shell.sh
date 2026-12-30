# shellcheck shell=bash
# Shared QEMU mesh driver fixture helpers. Callers set MESHSETUP, MESH_STATE,
# KEYS, and R9_DRIVER_FIXTURES before inviting a protected-profile client.
r9_driver_client() {
    local role="$1" name="$2" user="$3" uid="$4" groups="$5"
    local out node rel xpub epub
    "$R9_DRIVER_FIXTURES" key "$KEYS/$role.key" || return 1
    xpub=$(tr -d '\n' < "$KEYS/$role.key/x25519.pub")
    epub=$(tr -d '\n' < "$KEYS/$role.key/ed25519.pub")
    out=$("$MESHSETUP" invite --root "$KEYS/mesh" --domain mesh \
        --pubkey "$xpub" --sign-pub "$epub" --name "$name" --user "$user" \
        --uid "$uid" --groups "$groups") || return 1
    node=$(printf '%s\n' "$out" | sed -n 's/^domain=.* node=\([0-9a-f]*\).*/\1/p')
    rel=$(printf '%s\n' "$out" | sed -n 's/^domain=.* cred=\(peers\/[0-9a-f]*\.cred\).*/\1/p')
    [ -n "$node" ] && [ -n "$rel" ] && [ -f "$MESH_STATE/$rel" ] || return 1
    mkdir -p "$MESH_STATE/driver-clients/$role"
    cp "$MESH_STATE/$rel" "$MESH_STATE/driver-clients/$role/user.cred"
    cp "$KEYS/$role.key/x25519" "$MESH_STATE/driver-clients/$role/x25519"
    # Output globals are consumed by the sourcing gate wrapper.
    # shellcheck disable=SC2034
    R9_DRIVER_CLIENT_NODE="$node"
    # shellcheck disable=SC2034
    R9_DRIVER_CLIENT_CRED="$MESH_STATE/$rel"
}
