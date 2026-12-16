#!/usr/bin/env bash
# H16 x64 venue check: run the four x64 composed gates serially at given refs and accels on a
# native amd64 Linux host (or a CI runner), then classify each failure as venue vs code
# against the Rosetta/Docker baselines (nix/gates/x64-venue-baseline.json).
#
# usage: bash nix/gates/x64-venue-check.sh [options] [REF...]
#   REF          a commit-ish, or BASE+PICK[+PICK...] (cherry-picks onto BASE in a throwaway
#                worktree).  Default: 9fe5bde4+1c0334ce HEAD.
#   --accel A    auto (default: kvm and tcg when /dev/kvm is usable, else tcg), or a
#                comma list of kvm, tcg, kvm-qemu64 (KVM with -cpu qemu64: splits TCG
#                from the qemu64/fxsave CPU path).
#   --gates G    comma list of smoke-smp1,net-smoke,auth,tier1 (default: all four).
#   --out DIR    results root (default target/gates/x64-venue).
#   --report-only  skip the runs; rebuild the report from DIR.
#
# Env: R9_VENUE_GATE_TIMEOUT (seconds per gate, default 7200), R9_QEMU_LOCK (flock file that
# keeps one QEMU at a time across processes, default /tmp/r9-qemu.lock), R9_VENUE_FORCE=1
# (run on a non-amd64-Linux host anyway).
#
# Output: DIR/<ref>/meta.json, DIR/<ref>/<accel>/<gate>.log (the app's stdout+stderr),
# <gate>.rc ("rc seconds"), <gate>.out/ (the gate's own captures), DIR/summary.tsv,
# DIR/summary.md and DIR/summary.json.

set -euo pipefail

err() { echo "x64-venue-check: error: $*" >&2; exit 1; }
say() { echo "x64-venue-check: $*" >&2; }

REPO=$(git rev-parse --show-toplevel 2>/dev/null) || err "run from inside the r9 checkout"
HERE="$REPO/nix/gates"
SIG="$HERE/x64-venue-sig.py"
BASELINE="$HERE/x64-venue-baseline.json"

ACCEL=auto
GATES=smoke-smp1,net-smoke,auth,tier1
OUT="$REPO/target/gates/x64-venue"
REPORT_ONLY=0
REFS=()
while [ $# -gt 0 ]; do
	case "$1" in
		--accel) ACCEL=$2; shift 2 ;;
		--gates) GATES=$2; shift 2 ;;
		--out) OUT=$2; shift 2 ;;
		--report-only) REPORT_ONLY=1; shift ;;
		-h|--help) sed -n '2,25p' "$0"; exit 0 ;;
		-*) err "unknown option $1" ;;
		*) REFS+=("$1"); shift ;;
	esac
done
[ ${#REFS[@]} -gt 0 ] || REFS=(9fe5bde4+1c0334ce HEAD)
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac
WT_ROOT="${R9_VENUE_WT:-$REPO/target/x64-venue-wt}"
GATE_TIMEOUT="${R9_VENUE_GATE_TIMEOUT:-7200}"
LOCK="${R9_QEMU_LOCK:-/tmp/r9-qemu.lock}"

PY=$(command -v python3 || true)
run_py() {
	if [ -n "$PY" ]; then "$PY" -I "$@"; else nix run nixpkgs#python3 -- -I "$@"; fi
}

kvm_usable() { [ -c /dev/kvm ] && [ -r /dev/kvm ] && [ -w /dev/kvm ]; }

write_report() {
	mkdir -p "$OUT"
	run_py "$SIG" report --run-root "$OUT" --baseline "$BASELINE" --json "$OUT/summary.json" > "$OUT/summary.md"
	cat "$OUT/summary.md"
	say "report: $OUT/summary.md"
}

if [ "$REPORT_ONLY" = 1 ]; then
	write_report
	exit 0
fi

if [ "$(uname -s)/$(uname -m)" != "Linux/x86_64" ] && [ "${R9_VENUE_FORCE:-0}" != 1 ]; then
	err "this check is for a native amd64 Linux host (got $(uname -s)/$(uname -m)); R9_VENUE_FORCE=1 overrides"
fi
command -v nix >/dev/null || err "nix not on PATH"

if [ "$ACCEL" = auto ]; then
	if kvm_usable; then ACCEL=kvm,tcg; else ACCEL=tcg; say "/dev/kvm not usable: TCG only"; fi
fi
IFS=, read -r -a ACCELS <<<"$ACCEL"
IFS=, read -r -a GATE_LIST <<<"$GATES"
for a in "${ACCELS[@]}"; do
	case "$a" in
		kvm|kvm-qemu64) kvm_usable || err "accel $a requested but /dev/kvm is not usable (exists, readable, writable)" ;;
		tcg) ;;
		*) err "accel $a: want kvm, tcg or kvm-qemu64" ;;
	esac
done
for g in "${GATE_LIST[@]}"; do
	case "$g" in smoke-smp1|net-smoke|auth|tier1) ;; *) err "gate $g: want smoke-smp1, net-smoke, auth or tier1" ;; esac
done

if pgrep -f '[q]emu-system-x86_64' >/dev/null 2>&1; then
	say "warning: a qemu-system-x86_64 is already running; each gate waits on $LOCK, but a QEMU outside that lock still competes"
fi
HAVE_FLOCK=0
command -v flock >/dev/null && HAVE_FLOCK=1
[ "$HAVE_FLOCK" = 1 ] || say "warning: flock missing; gates run serially here but are not locked against other QEMU users"

ensure_commit() {
	git -C "$REPO" cat-file -e "$1^{commit}" 2>/dev/null && return 0
	say "fetching $1 from origin"
	git -C "$REPO" fetch -q --no-tags origin "$1" 2>/dev/null || true
	git -C "$REPO" cat-file -e "$1^{commit}" 2>/dev/null || err "commit $1 not found (push it, or fetch it into this clone)"
}

# Sets REF_LABEL, REF_DIR for one REF spec.
prepare_ref() {
	local spec=$1 base picks=() p sha
	IFS=+ read -r -a parts <<<"$spec"
	base=${parts[0]}
	picks=("${parts[@]:1}")
	ensure_commit "$base"
	for p in ${picks[@]+"${picks[@]}"}; do ensure_commit "$p"; done
	sha=$(git -C "$REPO" rev-parse "$base^{commit}")
	if [ ${#picks[@]} -eq 0 ]; then
		REF_LABEL="$spec"
		case "$spec" in HEAD|*[!0-9a-f]*) REF_LABEL="$(printf '%s' "$spec" | tr -c 'A-Za-z0-9._+-' '_')-${sha:0:8}" ;; esac
	else
		REF_LABEL=$(printf '%s' "$spec" | tr -c 'A-Za-z0-9._+-' '_')
	fi
	REF_DIR="$WT_ROOT/$REF_LABEL"
	if [ -e "$REF_DIR" ]; then
		git -C "$REPO" worktree remove --force "$REF_DIR" 2>/dev/null || rm -rf "$REF_DIR"
		git -C "$REPO" worktree prune
	fi
	mkdir -p "$WT_ROOT"
	git -C "$REPO" worktree add -q --detach "$REF_DIR" "$sha"
	for p in ${picks[@]+"${picks[@]}"}; do
		git -C "$REF_DIR" -c user.name=x64-venue -c user.email=x64-venue@invalid -c commit.gpgsign=false \
			cherry-pick --no-edit "$p" >/dev/null || err "cherry-pick $p onto $base failed"
	done
}

contains() { git -C "$REF_DIR" merge-base --is-ancestor "$1" HEAD 2>/dev/null && echo true || echo false; }

write_meta() {
	local dir=$1 spec=$2 h20_4=false mesh_only=false
	grep -q '^path = "/amd64/bin/hkeyfs"' "$REF_DIR/xtask/manifests/amd64/auth.toml" 2>/dev/null || h20_4=true
	[ -f "$REF_DIR/xtask/fixtures/root/build/x86_64/auth-sweep.rc" ] || mesh_only=true
	cat >"$dir/meta.json" <<EOF
{
  "label": "$REF_LABEL",
  "spec": "$spec",
  "sha": "$(git -C "$REF_DIR" rev-parse HEAD)",
  "tree": "$(git -C "$REF_DIR" rev-parse 'HEAD^{tree}')",
  "fixes": {
    "1c0334ce": $(contains 1c0334ce),
    "H12": $(contains eae30632),
    "H13": $(contains e4ea190a),
    "H20.4": $h20_4,
    "MESH-ONLY": $mesh_only
  },
  "host": "$(uname -srm)",
  "kvm_usable": $(kvm_usable && echo true || echo false),
  "date": "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
}
EOF
}

gate_app() {
	case "$1" in
		smoke-smp1) echo boot-r9-smoke-x64 ;;
		net-smoke) echo boot-r9-net-smoke-x64 ;;
		auth) echo boot-r9-auth-x64 ;;
		tier1) echo boot-r9-tier1-x64 ;;
	esac
}

run_gate() {
	local accel=$1 gate=$2 dir=$3 app env=() rc t0
	app=$(gate_app "$gate")
	case "$accel" in
		kvm) env+=(R9_ACCEL=kvm) ;;
		kvm-qemu64) env+=(R9_ACCEL=kvm R9_CPU=qemu64) ;;
		tcg) env+=(R9_ACCEL=tcg) ;;
	esac
	[ "$gate" = smoke-smp1 ] && env+=(R9_SMP=1)
	env+=(R9_GATE_OUT="$dir/$gate.out")
	rm -rf "$dir/$gate.out" "$dir/$gate.log" "$dir/$gate.rc"
	mkdir -p "$dir/$gate.out"
	say "$REF_LABEL $accel $gate: ${env[*]} nix run .#$app"
	t0=$(date +%s)
	set +e
	(
		cd "$REF_DIR"
		cmd=(timeout --foreground -k 60 "$GATE_TIMEOUT" env "${env[@]}" nix run ".#$app")
		if [ "$HAVE_FLOCK" = 1 ]; then flock "$LOCK" "${cmd[@]}"; else "${cmd[@]}"; fi
	) >"$dir/$gate.log" 2>&1
	rc=$?
	set -e
	[ "$rc" = 124 ] && echo "x64-venue-check: wrapper timeout after ${GATE_TIMEOUT}s" >>"$dir/$gate.log"
	echo "$rc $(( $(date +%s) - t0 ))" >"$dir/$gate.rc"
	printf '%s\t%s\t%s\t%s\t%s\n' "$REF_LABEL" "$accel" "$gate" "$rc" "$(( $(date +%s) - t0 ))" >>"$OUT/summary.tsv"
	say "$REF_LABEL $accel $gate: rc=$rc ($(( $(date +%s) - t0 ))s)"
}

mkdir -p "$OUT"
[ -f "$OUT/summary.tsv" ] || printf 'ref\taccel\tgate\trc\tseconds\n' >"$OUT/summary.tsv"
for spec in "${REFS[@]}"; do
	prepare_ref "$spec"
	mkdir -p "$OUT/$REF_LABEL"
	write_meta "$OUT/$REF_LABEL" "$spec"
	for accel in "${ACCELS[@]}"; do
		mkdir -p "$OUT/$REF_LABEL/$accel"
		for gate in "${GATE_LIST[@]}"; do
			run_gate "$accel" "$gate" "$OUT/$REF_LABEL/$accel"
		done
	done
	[ "${R9_VENUE_KEEP_WT:-0}" = 1 ] || { git -C "$REPO" worktree remove --force "$REF_DIR" || true; }
done
write_report
