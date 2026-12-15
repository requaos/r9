#!/usr/bin/env bash
# Compose the packaged x86_64 kernel with one image. Terminal mode boots chain.paq; CPU
# mode boots cpu.paq with `init=/amd64/init -c` so cpurc starts networking, authentication
# and the CPU listener.
# The --system and --net flags override R9_SYSTEM and R9_NET. Defaults are terminal and
# slirp. Tap requires a successful net-doctor preflight. Select TCG explicitly on hosts
# without KVM.
#
# Env contract (the flake app apps.x86_64-linux.boot-r9-x64 exports the
# package paths; a standalone run needs the same values):
#   R9_ROOT             the r9 checkout root (default $PWD); the app is
#                       run from the repo root.
#   R9_KERNEL_X64_PKG   REQUIRED — the r9 kernel-x64 package's store
#                       path; the kernel arrives ONLY via this
#                       nix-controlled, read-only store path (presence
#                       validated before the builder runs).
#   R9_ISO_BUILDER      REQUIRED — r9's exported iso-builder script
#                       (<pkg>/bin/r9-iso-builder).
#   R9_NETDEV_EMITTER   REQUIRED — r9's netdev-args emitter bin; the
#                       qemu netdev+device argv tokens come ONLY from
#                       its output for the selected mode (D-05: the
#                       D-04 hostfwd remap and the NixOS tap helper path
#                       are pinned TOML data, never script text).
#   R9_NET_DOCTOR       Required for tap; checks host setup without modifying it.
#   R9_AUTHDOMAIN_GEN   REQUIRED when the selected image's manifest
#                       carries an authdomain entry (cpu); ignored
#                       otherwise.
#   R9_GATE_OUT         output dir (default target/gates/boot-r9-x64);
#                       the compose scratch dir lives under it.
#   R9_ACCEL            kvm (default) | tcg — no auto, no silent
#                       downgrade (see above).
#   R9_CPU              override the cpu model (default: host under kvm,
#                       qemu64 under tcg).
#   R9_SMP              the -smp CPU count (default 2; SMP-01/SMP-09,
#                       D-24).  =1 keeps the retained single-CPU smoke leg.
#   R9_MEM              Guest RAM (default 1024M).
#   R9_NET              default net mode when no --net flag:
#                       slirp|tap|vmnet (default slirp).  The flag wins
#                       over the env; venue-validated at parse.
#   R9_SYSTEM           default system mode when no --system flag:
#                       terminal|cpu (default terminal).  The flag wins
#                       over the env; cpu is the full-system venue.
#   KERNDATE            Timestamp override; defaults to the current epoch time.
#
# Wrapper provides (the flake app's runtimeInputs):
# bootR9X64RuntimeInputs — the Rust toolchain (`cargo xtask image`),
# qemu, expect, procps, iproute2 and the text tools.
#
# usage: nix run .#boot-r9-x64 [-- --net=slirp|tap|vmnet] [-- --system=terminal|cpu]   (from the r9 repo root; defaults slirp/terminal — cpu is the full system: net + auth + cpu listener)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/boot-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

# Check the checkout and kernel package.

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
for m in chain cpu; do
	[ -f "$R9_ROOT/xtask/manifests/amd64/$m.toml" ] \
		|| err "$R9_ROOT/xtask/manifests/amd64/$m.toml is missing — the $m image manifest is part of this checkout"
done

[ -n "${R9_KERNEL_X64_PKG:-}" ] || err "R9_KERNEL_X64_PKG unset — run via the flake app (nix run .#boot-r9-x64), which exports the r9 kernel-x64 store path"
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG $R9_KERNEL_X64_PKG: not a directory (unrealised store path?)"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	# find fallback: the package's layout is the published contract, but
	# locate the ELF by name rather than failing blind on a layout drift
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

[ -n "${R9_ISO_BUILDER:-}" ] || err "R9_ISO_BUILDER unset — run via the flake app (nix run .#boot-r9-x64), which exports r9's iso-builder script path"
# a plain -x accepts DIRECTORIES too (the package root passes it —
# measured); the contract is the executable FILE <pkg>/bin/r9-iso-builder
[ -f "$R9_ISO_BUILDER" ] && [ -x "$R9_ISO_BUILDER" ] \
	|| err "R9_ISO_BUILDER $R9_ISO_BUILDER: not an executable file (want <pkg>/bin/r9-iso-builder — a directory here means the app exported the package root, or the pin predates r9's iso-builder export)"

# --- step 0b: accel selection (no silent downgrade) --------------------

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=$R9_ACCEL — no silent downgrade: set R9_ACCEL=tcg explicitly for the TCG fallback (the Phase-13 discipline)"
		R9_CPU="${R9_CPU:-host}"
		;;
	tcg)
		R9_CPU="${R9_CPU:-qemu64}"
		;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac

# --- step 0c: net mode selection (--net flag > R9_NET > slirp) ---------

# the venue names the valid modes (D-01): linux's legs are slirp+tap,
# darwin's are slirp+vmnet (the manual leg, HNET-04) — a cross-venue
# request is a usage error HERE, never an obscure failure inside qemu
case "$(uname -s)" in
	Linux)	VENUE=linux ;;
	Darwin)	VENUE=darwin ;;
	*) err "uname $(uname -s): unsupported venue for --net (want linux|darwin)" ;;
esac

# the script's argument surface: --net=<mode> and --system=<mode>, the
# = forms alone (--net tap / --system cpu are NOT accepted — one
# accepted form per flag, no ambiguity; duplicates are errors)
NET_FLAG=
SYSTEM_FLAG=
for ARG in "$@"; do
	case "$ARG" in
	--net=*)
		[ -z "$NET_FLAG" ] || err "duplicate --net ('$ARG' after '$NET_FLAG') — one net mode per boot"
		NET_FLAG="$ARG"
		;;
	--system=*)
		[ -z "$SYSTEM_FLAG" ] || err "duplicate --system ('$ARG' after '$SYSTEM_FLAG') — one system mode per boot"
		SYSTEM_FLAG="$ARG"
		;;
	*) err "unknown argument '$ARG' — the accepted forms are --net=<mode> and --system=<mode> (usage: nix run .#boot-r9-x64 -- --net=slirp|tap|vmnet --system=terminal|cpu)" ;;
	esac
done

if [ -n "$NET_FLAG" ]; then
	NET_MODE="${NET_FLAG#--net=}"
else
	NET_MODE="${R9_NET:-slirp}"
fi

case "$NET_MODE" in
	slirp)	;;
	tap)
		[ "$VENUE" = linux ] || err "--net=tap on $VENUE: cross-venue (tap is the linux leg; $VENUE's valid net modes: slirp vmnet)"
		;;
	vmnet)
		[ "$VENUE" = darwin ] || err "--net=vmnet on $VENUE: cross-venue (vmnet is darwin's manual leg, HNET-04; $VENUE's valid net modes: slirp tap)"
		;;
	*) err "--net/R9_NET=$NET_MODE: want slirp|tap|vmnet (the valid net modes)" ;;
esac

# --- step 0d: system mode selection (--system flag > R9_SYSTEM > terminal)

if [ -n "$SYSTEM_FLAG" ]; then
	SYSTEM_MODE="${SYSTEM_FLAG#--system=}"
else
	SYSTEM_MODE="${R9_SYSTEM:-terminal}"
fi

case "$SYSTEM_MODE" in
	terminal)	;;
	cpu)	;;
	*) err "--system/R9_SYSTEM=$SYSTEM_MODE: want terminal|cpu (the valid system modes)" ;;
esac

# the netdev argv comes ONLY from r9's emitter (D-05) — the contract
# check mirrors R9_ISO_BUILDER's -f/-x shape
[ -n "${R9_NETDEV_EMITTER:-}" ] || err "R9_NETDEV_EMITTER unset — run via the flake app (nix run .#boot-r9-x64), which exports r9's netdev-args emitter path"
[ -f "$R9_NETDEV_EMITTER" ] && [ -x "$R9_NETDEV_EMITTER" ] \
	|| err "R9_NETDEV_EMITTER $R9_NETDEV_EMITTER: not an executable file (want <pkg>/bin/r9-netdev-args)"

# Run read-only tap checks before assembly; report failures and stop.
if [ "$NET_MODE" = tap ]; then
	[ -n "${R9_NET_DOCTOR:-}" ] || err "R9_NET_DOCTOR unset — run via the flake app (nix run .#boot-r9-x64), which exports the r9-net-doctor path (the tap leg's D-03 gate)"
	[ -f "$R9_NET_DOCTOR" ] && [ -x "$R9_NET_DOCTOR" ] \
		|| err "R9_NET_DOCTOR $R9_NET_DOCTOR: not an executable file (want <pkg>/bin/r9-net-doctor)"
	DOCTOR_RC=0
	# shellcheck disable=SC2312  # the captured rc is the point: FAIL => print + abort
	DOCTOR_OUT=$(HARVEY="$R9_ROOT/xtask/fixtures/root" "$R9_NET_DOCTOR" --mode tap) || DOCTOR_RC=$?
	if [ "$DOCTOR_RC" -ne 0 ]; then
		printf '%s\n' "$DOCTOR_OUT" >&2
		err "tap prereqs unmet — the doctor's findings + per-issue remediation blocks are above; full report: nix run .#net-doctor -- --mode tap (the doctor is read-only: the human applies the remediations, then retries — no silent downgrade, ever)"
	fi
	printf '%s\n' "$DOCTOR_OUT"
fi

# shellcheck disable=SC2312  # the rc rides the ||: an emitter failure is a named contract error (its stderr passed through above)
NETDEV_ARGV=$("$R9_NETDEV_EMITTER" --mode "$NET_MODE") \
	|| err "the netdev emitter failed for mode $NET_MODE (its diagnostics are above; the argv comes only from the pinned r9 TOML — D-05)"
[ -n "$NETDEV_ARGV" ] || err "the netdev emitter printed no netdev argv for mode $NET_MODE"

echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== r9 kernel package: $R9_KERNEL_X64_PKG"
echo "   kernel:        $R9_KERNEL"
echo "   iso-builder:   $R9_ISO_BUILDER"
echo "   netdev emitter: $R9_NETDEV_EMITTER"
echo "   netdev argv ($NET_MODE): $NETDEV_ARGV"
echo "   shape:         q35 accel=$R9_ACCEL cpu=$R9_CPU"
echo "   system:        $SYSTEM_MODE"
if [ "$SYSTEM_MODE" = cpu ]; then
	echo "   full system: net + auth + cpu listener together (the §15 cpu image + the bootconf append; cpurc's ladder brings the listeners up — D-07's session recipe can dial 127.0.0.1:17010/5670 once LISTEN-17010 prints)"
else
	echo "   terminal:   the chain image, no append (the existing gates' path)"
fi

export KERNDATE="${KERNDATE:-$(date +%s)}"

mkdir -p "$R9_GATE_OUT"

# Assemble only the selected image.

if [ "$SYSTEM_MODE" = cpu ]; then
	IMAGE=cpu
	# the §15 cpu manifest carries authdomain entries: the engine runs
	# the host p9sk1 generator and writes target/images/x86_64/cpu.creds
	# (0600).  The chain manifest carries none, so the terminal path
	# does not require the generator.
	[ -n "${R9_AUTHDOMAIN_GEN:-}" ] || err "R9_AUTHDOMAIN_GEN unset — the cpu image's manifest carries a bake-time authdomain generator; run via the flake app (nix run .#boot-r9-x64)"
	[ -f "$R9_AUTHDOMAIN_GEN" ] && [ -x "$R9_AUTHDOMAIN_GEN" ] \
		|| err "R9_AUTHDOMAIN_GEN $R9_AUTHDOMAIN_GEN: not an executable file (want <pkg>/bin/authdomain-gen)"
else
	IMAGE=chain
fi
echo "== step 1/3: assembling image $IMAGE (cargo xtask image --arch x86-64 --image $IMAGE)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image "$IMAGE" ) \
	|| err "$IMAGE image assembly failed (the engine's diagnostics are above)"
BOOT_PAQ="$R9_ROOT/target/images/x86_64/$IMAGE.paq"
[ -s "$BOOT_PAQ" ] || err "$BOOT_PAQ missing/empty after assembly (the $IMAGE manifest bakes it)"
echo "== image ok: $BOOT_PAQ"

# --- step 2: compose the ISO -------------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	rm -rf "$TMPD"
}
trap cleanup EXIT

if [ "$SYSTEM_MODE" = cpu ]; then
	# GRUB delivers the init override as the Multiboot2 command line.
	echo "== step 2/3: composing the ISO (r9's iso-builder: kernel + cpu.paq as /boot/bootfs.paq + the bootconf append init=/amd64/init -c)"
	"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" --append="init=/amd64/init -c" "$BOOT_PAQ" bootfs.paq \
		|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
else
	echo "== step 2/3: composing the ISO (r9's iso-builder: kernel + chain.paq as /boot/bootfs.paq)"
	"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$BOOT_PAQ" bootfs.paq \
		|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
fi
ISO="$TMPD/boot.iso"
[ -s "$ISO" ] || err "$ISO missing/empty after the iso-builder"

# --- step 3: launch qemu (foreground; stdio is the console) ------------

# Split the emitter's space-delimited tokens into QEMU arguments.
# shellcheck disable=SC2086  # the word-split IS the argv
set -- qemu-system-x86_64 \
	-M q35 -cpu "$R9_CPU" -smp "${R9_SMP:-2}" -m "${R9_MEM:-1024M}" -accel "$R9_ACCEL" \
	-cdrom "$ISO" \
	$NETDEV_ARGV \
	-nographic

# always print the assembled argv so captured gate logs are
# self-describing (run-r9.sh's discipline); the launching line names
# the selected system so a human terminal shows which venue is up
echo "== step 3/3: launching qemu — system=$SYSTEM_MODE, interactive on stdio (ctrl-a x to quit)"
echo "== qemu argv: $*"

set +e
# Tee the interactive session to the gate log. Propagate QEMU's status, not tee's.
BOOT_LOG="$R9_GATE_OUT/boot-r9.log"
: >"$BOOT_LOG"
printf '== boot-r9 capture: %s\n' "$BOOT_LOG" | tee -a "$BOOT_LOG"
"$@" 2>&1 | tee -a "$BOOT_LOG"
RC=${PIPESTATUS[0]}
set -e
exit "$RC"
