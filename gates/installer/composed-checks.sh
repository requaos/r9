#!/bin/sh
# Host-side composition checks for the installer: run non-destructive dry-run
# staging for standalone and join topologies, prove deterministic Nix output,
# scan for inline secrets, and prove dry-run never invokes r9-rebuild.
# This is not a QEMU guest or bare-metal test.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

usage() {
    cat <<'EOF'
Usage: gates/installer/composed-checks.sh [-h|--help]

Builds/runs the host `inst` binary through `cargo run --quiet` and checks:
  - standalone and join `--dry-run --non-interactive` staging
  - valid `OK ... digest=...` output and staged hardware.nix/configuration.nix
  - deterministic restaging byte-for-byte
  - no inline secret markers in generated Nix
  - `--dry-run --yes` never invokes a fake --r9-rebuild
  - invalid CLI arch and missing --yes are refused without invoking rebuild

Environment:
  CARGO=/path/to/cargo   Cargo program to use (default: cargo)
  TMPDIR=/short/path     Temp directory root (default: system TMPDIR or /tmp)

Host-only: no QEMU guest, network, or bare-metal success is claimed.
EOF
}

case "${1:-}" in
    "") ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    usage >&2
    exit 2
fi

CARGO=${CARGO:-cargo}
command -v "$CARGO" >/dev/null 2>&1 || {
    echo "composed-checks: cargo not found: $CARGO" >&2
    exit 1
}

manifest=sys/src/libstd_r9/examples/inst/Cargo.toml
work=$(mktemp -d "${TMPDIR:-/tmp}/r9-installer-composed.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM

fail() {
    echo "composed-checks: FAIL: $*" >&2
    exit 1
}

run_inst() {
    "$CARGO" run --quiet --manifest-path "$manifest" --bin inst -- "$@"
}

assert_no_secrets() {
    file=$1
    if grep -Ein '!priv=|!psk=|!password=|dom\.psk|signpriv=|wifi_psk|password[[:space:]]*=|passwd[[:space:]]*=' "$file" >/dev/null 2>&1; then
        echo "composed-checks: secret-like marker found in $file" >&2
        exit 1
    fi
}

standalone_stage="$work/standalone-stage"
join_stage="$work/join-stage"

echo "==> standalone dry-run staging"
run_inst --dry-run --non-interactive --stage-dir "$standalone_stage" \
    --sysname pi-test --domain test.r9 --topology 1b --arch aarch64 --diskless \
    > "$work/standalone.out"
grep -Eq '^OK sysname=pi-test arch=aarch64 digest=[0-9a-f]{64} stage=' "$work/standalone.out" \
    || fail "standalone dry-run did not print the expected OK line"
grep -F -e 'dry-run: staged' "$work/standalone.out" >/dev/null \
    || fail "standalone dry-run did not report staging"
[ -s "$standalone_stage/hardware.nix" ] || fail "standalone hardware.nix missing/empty"
[ -s "$standalone_stage/configuration.nix" ] || fail "standalone configuration.nix missing/empty"
grep -F -e 'sysname = "pi-test";' "$standalone_stage/configuration.nix" >/dev/null \
    || fail "standalone configuration.nix missing sysname"
grep -F -e 'domain = "test.r9";' "$standalone_stage/configuration.nix" >/dev/null \
    || fail "standalone configuration.nix missing domain"
assert_no_secrets "$standalone_stage/hardware.nix"
assert_no_secrets "$standalone_stage/configuration.nix"

cp "$standalone_stage/hardware.nix" "$work/standalone-hardware.nix"
cp "$standalone_stage/configuration.nix" "$work/standalone-configuration.nix"

echo "==> deterministic standalone restaging"
run_inst --dry-run --non-interactive --stage-dir "$standalone_stage" \
    --sysname pi-test --domain test.r9 --topology 1b --arch aarch64 --diskless \
    > "$work/standalone-2.out"
cmp "$work/standalone-hardware.nix" "$standalone_stage/hardware.nix" >/dev/null \
    || fail "standalone hardware.nix is not deterministic"
cmp "$work/standalone-configuration.nix" "$standalone_stage/configuration.nix" >/dev/null \
    || fail "standalone configuration.nix is not deterministic"
sed -n 's/^OK sysname=pi-test arch=aarch64 digest=\([0-9a-f]*\) .*/\1/p' "$work/standalone.out" \
    > "$work/digest-1"
sed -n 's/^OK sysname=pi-test arch=aarch64 digest=\([0-9a-f]*\) .*/\1/p' "$work/standalone-2.out" \
    > "$work/digest-2"
cmp "$work/digest-1" "$work/digest-2" >/dev/null \
    || fail "standalone generation digest changed across identical dry-runs"

echo "==> join dry-run staging"
run_inst --dry-run --non-interactive --stage-dir "$join_stage" \
    --sysname join-test --domain acme.r9 --topology 2 --arch aarch64 --diskless \
    > "$work/join.out"
grep -Eq '^OK sysname=join-test arch=aarch64 digest=[0-9a-f]{64} stage=' "$work/join.out" \
    || fail "join dry-run did not print the expected OK line"
grep -F -e 'dry-run: staged' "$work/join.out" >/dev/null \
    || fail "join dry-run did not report staging"
[ -s "$join_stage/hardware.nix" ] || fail "join hardware.nix missing/empty"
[ -s "$join_stage/configuration.nix" ] || fail "join configuration.nix missing/empty"
grep -F -e 'sysname = "join-test";' "$join_stage/configuration.nix" >/dev/null \
    || fail "join configuration.nix missing sysname"
grep -F -e 'domain = "acme.r9";' "$join_stage/configuration.nix" >/dev/null \
    || fail "join configuration.nix missing domain"
grep -F -e 'mesh.join' "$join_stage/configuration.nix" >/dev/null \
    || fail "join configuration.nix missing mesh.join declaration"
assert_no_secrets "$join_stage/hardware.nix"
assert_no_secrets "$join_stage/configuration.nix"

fake_rebuild="$work/r9-rebuild-fake"
marker="$work/rebuild-invoked"
cat > "$fake_rebuild" <<'EOF'
#!/bin/sh
: > "$R9_FAKE_MARKER"
exit 0
EOF
chmod +x "$fake_rebuild"

echo "==> dry-run with --yes must not invoke r9-rebuild"
export R9_FAKE_MARKER="$marker"
run_inst --dry-run --yes --non-interactive --stage-dir "$work/fake-stage" \
    --sysname dry-test --domain test.r9 --topology 1b --arch aarch64 --diskless \
    --r9-rebuild "$fake_rebuild" > "$work/fake.out"
[ ! -e "$marker" ] || fail "dry-run invoked r9-rebuild"
grep -F -e 'dry-run: staged' "$work/fake.out" >/dev/null \
    || fail "dry-run --yes did not report staging"

echo "==> negative CLI checks"
if run_inst --dry-run --non-interactive --stage-dir "$work/bad-stage" --arch mips \
    > "$work/bad.out" 2>&1; then
    fail "invalid --arch was accepted"
fi
grep -F -e "invalid --arch" "$work/bad.out" >/dev/null \
    || fail "invalid --arch did not report a clear error"
[ ! -e "$marker" ] || fail "invalid CLI invoked r9-rebuild"

if run_inst --non-interactive --stage-dir "$work/no-yes-stage" \
    --sysname noyes --domain test.r9 --topology 1b --arch aarch64 --diskless \
    --r9-rebuild "$fake_rebuild" > "$work/no-yes.out" 2>&1; then
    fail "non-interactive install without --yes was accepted"
fi
grep -F -e "refusing to install without --yes" "$work/no-yes.out" >/dev/null \
    || fail "missing --yes did not report the documented refusal"
[ ! -e "$marker" ] || fail "refused install invoked r9-rebuild"
unset R9_FAKE_MARKER

echo "composed-checks: PASS (host dry-run composition only; no QEMU/bare-metal pass claimed)"
