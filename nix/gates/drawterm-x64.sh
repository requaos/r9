#!/usr/bin/env bash
# Connect nixpkgs drawterm to the CPU image's loopback forwards: host 17010 to guest 17010
# and host 5670 to guest 567. Pin the connection with -O and let drawterm prompt for the
# password.
# Keep `-s ''` before -O. Otherwise the secstore probe can reuse the explicit auth port,
# where the two protocols wait indefinitely for different replies. The default secstore
# port is not forwarded.
#
# Encryption: the DEFAULT is encrypted (devssl #D rc4_256 sha1 via
# pushssl — D-15).  No -e flag appears in any line this wrapper prints;
# `-e clear` is the documented DEBUG fallback only.
#
# This wrapper accepts no arguments. The flake exports DRAWTERM_BIN; standalone runs must
# set it to the drawterm executable.
#   R9_ROOT        the r9 checkout root (default $PWD); the app is run
#                  from the repo root.
#   R9_CREDS_FILE  default $R9_ROOT/target/images/x86_64/cpu.creds
#                  (r9's assembler output at 0600).
#
# usage: nix run .#drawterm        (windowed when a display exists;
#                                   headless falls back LOUDLY to -G)

set -eu

R9_ROOT="${R9_ROOT:-$PWD}"
R9_CREDS_FILE="${R9_CREDS_FILE:-$R9_ROOT/target/images/x86_64/cpu.creds}"

err() { echo "error: $*" >&2; exit 1; }

[ -n "${DRAWTERM_BIN:-}" ] || err "DRAWTERM_BIN unset — run via the flake app (nix run .#drawterm), which exports the package binary path"
[ -f "$DRAWTERM_BIN" ] && [ -x "$DRAWTERM_BIN" ] \
	|| err "DRAWTERM_BIN $DRAWTERM_BIN: not an executable file"

[ $# -eq 0 ] || err "unknown argument(s): $* — this wrapper takes no arguments; the connection is pinned (usage: nix run .#drawterm)"

# Check that the CPU image produced a credentials file without extracting its password.
[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -s "$R9_CREDS_FILE" ] \
	|| err "$R9_CREDS_FILE missing/empty — assemble r9's cpu image first: cargo xtask image --arch x86-64 --image cpu (or nix run .#boot-r9-x64 -- --system=cpu, which assembles and boots it)"
grep -q '^user=' "$R9_CREDS_FILE" || err "$R9_CREDS_FILE: no user= line (the parse contract)"
grep -q '^password=.' "$R9_CREDS_FILE" || err "$R9_CREDS_FILE: the password= line is empty (the bake wrote no DEMO password)"

# --- the scrub (Pitfall 3): before anything else ----------------------
# drawterm's no-O path reads $cpu/$auth/$USER as connection defaults;
# unset them here AND pin -O below — belt and suspenders, but the pin
# is what actually carries the session (with -O the env reads never
# execute).
unset cpu auth PASS USER

# --- the pin (seam-derived loopback literals) -------------------------
DT_CPU=127.0.0.1
DT_AUTH='tcp!127.0.0.1!5670'
DT_USER=glenda
SPEC="cpu=$DT_CPU,auth=$DT_AUTH,user=$DT_USER"

# Print both display modes. In interactive Bash, quote the connection spec to protect the
# exclamation marks in the auth address.
echo "== r9 cpu image creds: $R9_CREDS_FILE (read by path only; the DEMO password is drawterm's own prompt — never printed, never on argv)"
echo "== drawterm: connect line (windowed default, encrypted rc4_256 sha1):"
echo "   $DRAWTERM_BIN -s '' -O $SPEC"
echo "== text form (-G: no window, stdio session):"
echo "   $DRAWTERM_BIN -G -s '' -O $SPEC"

# --- exec --------------------------------------------------------------
# The `-s ''` rides BEFORE -O on BOTH lines — the gate's exact form
# (the no-secstore pin above; without it the probe parks on the AUTH
# port before the password prompt ever prints).
if [ -z "${DISPLAY:-}" ]; then
	echo "== DISPLAY unset — headless venue: running the -G stdio session (the windowed line needs a display; this is the loud fallback, never a silent downgrade)"
	exec "$DRAWTERM_BIN" -G -s '' -O "$SPEC"
fi
exec "$DRAWTERM_BIN" -s '' -O "$SPEC"
