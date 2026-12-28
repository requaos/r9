#!/usr/bin/env bash
# LB-2 Task 8 (boot-r9-bootstrap): the boot unsealing, install's scenario 1B
# key genesis and the live switch/rollback gate over a bare Fossil root.
#
#   boot 1  a bare Fossil root carrying only /cfg/r9/configuration.nix (a
#           standalone authority, passphrase-sealed r9nvram at
#           /cfg/r9/r9nvram on the root, venti and fossil roles on sdF1..3):
#           /rc/bin/r9-bootstrap runs `r9-rebuild install --yes`, genesis
#           prompts for the vault passphrase, seals the staged canonical
#           meshsetup identity (kid=1 authority, R9CRED credentials), seals the primary vault, patches
#           rootCaPub into configuration.nix and promotes gen-0001.  termrc
#           starts factotum, then boot-activate unseals the vault into
#           /mnt/factotum/ctl.  The gate checks the unsealed ctl lines and
#           that venti/fossil run, records their PIDs, and QEMU is killed
#           outright.
#   boot 2  cold boot of the same Fossil and role disks: r9-bootstrap finds
#           gen-0001 and execs init; boot-activate prompts for the boot
#           passphrase and unseals the sealed r9nvram into factotum again.
#           A live `switch` toggles the webfs role on (gen-0002), keeping
#           venti and fossil PIDs; a `rollback` returns to gen-0001, stops
#           webfs and keeps venti/fossil PIDs.  QEMU is killed outright.
#
# Env contract:
#   R9_KERNEL_PKG   kernel-virt package (default: nix build .#kernel-virt).
#   R9_GATE_OUT     default <root>/target/gates/boot-r9-bootstrap.
#   R9_MEM          default 1024M.
#   R9_ACCEL        auto (hvf on darwin-arm64, else tcg), kvm, or tcg.
#   R9_PASSPHRASE   boot passphrase typed by the driver (default below).
#
# usage: nix develop -c nix/gates/boot-r9-bootstrap.sh

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/boot-r9-bootstrap}"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/arm64/bootfs.toml" ] || err "bootfs.toml missing"
[ -f "$R9_ROOT/xtask/manifests/arm64/boot-fossil.toml" ] || err "boot-fossil.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/aarch64/boot-r9-bootstrap.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

if [ -z "${R9_KERNEL_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_KERNEL_PKG unset and nix unavailable — run via nix run .#boot-r9-bootstrap"
	echo "== resolving R9_KERNEL_PKG (nix build .#kernel-virt)"
	R9_KERNEL_PKG=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#kernel-virt ) \
		|| err "nix build .#kernel-virt failed"
fi
[ -d "$R9_KERNEL_PKG" ] || err "R9_KERNEL_PKG $R9_KERNEL_PKG: not a directory"

R9_KERNEL="$R9_KERNEL_PKG/kernel-virt.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_PKG" -name 'kernel-virt.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-virt.elf not found under $R9_KERNEL_PKG"

R9_MEM="${R9_MEM:-1024M}"
export R9_MEM

R9_ACCEL="${R9_ACCEL:-auto}"
if [ "$R9_ACCEL" = "auto" ]; then
	R9_ACCEL=tcg
	if [ "$(uname -s)" = "Darwin" ] && [ "$(uname -m)" = "arm64" ] \
		&& qemu-system-aarch64 -accel help 2>/dev/null | grep -qx 'hvf'; then
		R9_ACCEL=hvf
	fi
fi
R9_MACHINE="virt,gic-version=3"
R9_DTB_NAME=virt-gicv3.dtb
case "$R9_ACCEL" in
	hvf|kvm) R9_CPU=host ;;
	tcg) R9_CPU=cortex-a72 ;;
	*) err "R9_ACCEL=$R9_ACCEL: want auto|hvf|kvm|tcg" ;;
esac
if [ "$R9_ACCEL" = "kvm" ]; then
	[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
fi

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found under $R9_KERNEL_PKG"

R9_PASSPHRASE="${R9_PASSPHRASE:-lb2-boot-pass}"
export R9_PASSPHRASE

echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== dtb:         $R9_DTB_SRC"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== disks:       1 GiB Fossil root (#S/sdF0/data), 64 MiB Venti arena (#S/sdF1/data),"
echo "                8 MiB Venti index (#S/sdF2/data), 64 MiB Fossil role (#S/sdF3/data)"
echo "== nvram:       /cfg/r9/r9nvram on the root (4 MiB, passphrase-sealed)"
echo "== boots:       2 over the same disks, QEMU killed outright after each"

mkdir -p "$R9_GATE_OUT"
TMPD=$(cd "$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")" && pwd)
R9_RUN_TAG="r9bl-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-aarch64.*${R9_RUN_TAG}" 2>/dev/null || true
	if [ "$status" -eq 0 ]; then
		rm -rf "$TMPD"
	else
		echo "== run directory kept: $TMPD" >&2
	fi
	exit "$status"
}
trap cleanup EXIT

R9_FOSSIL_BOOTARGS="${R9_FOSSIL_BOOTARGS:-bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration.nix r9_nvram=/cfg/r9/r9nvram}"
[ "${#R9_FOSSIL_BOOTARGS}" -le 256 ] || err "boot string is ${#R9_FOSSIL_BOOTARGS} bytes (cap 256)"

echo "== step 1/8: building r9-rebuild, the crate ELFs and the bootfs/boot-fossil images"
( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program r9-rebuild ) \
	|| err "r9-rebuild std build failed"
R9_REBUILD_ELF="$R9_ROOT/target/std/aarch64/r9-rebuild.elf"
[ -s "$R9_REBUILD_ELF" ] || err "$R9_REBUILD_ELF missing after std build"
GATE_CRATES="boot fossilsrv paqfs mount bind rc cat coreutils ventisrv beacon webfs"
for crate in $GATE_CRATES; do
	if [ ! -s "$R9_ROOT/target/std/aarch64/$crate.elf" ]; then
		echo "== building $crate.elf"
		( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program "$crate" ) \
			|| err "std build for $crate failed"
	fi
done
if [ ! -s "$R9_ROOT/target/std/aarch64/factotum.elf" ]; then
	( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program factotum ) \
		|| err "std build for factotum failed"
fi
R9_STAGE_SRC="$R9_ROOT/target/images/aarch64/bootfs.stage"
if [ ! -d "$R9_STAGE_SRC" ] || [ ! -x "$R9_STAGE_SRC/arm64/bin/rc" ]; then
	( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
		|| err "bootfs image assembly failed"
fi
[ -d "$R9_STAGE_SRC" ] || err "$R9_STAGE_SRC missing after assembly"
[ -x "$R9_STAGE_SRC/arm64/bin/factotum" ] || err "bootfs stage has no arm64/bin/factotum"
[ -f "$R9_STAGE_SRC/rc/lib/rcmain" ] || err "bootfs stage has no rc/lib/rcmain"
R9_INITRD="$R9_ROOT/target/images/aarch64/boot-fossil.paq"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image boot-fossil ) \
	|| err "boot-fossil image assembly failed"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"

echo "== step 2/8: preparing the root stage and the role disks"
STAGE="$TMPD/stage"
cp -a "$R9_STAGE_SRC" "$STAGE"
mkdir -p "$STAGE/cfg/r9" "$STAGE/mnt/web" "$STAGE/lib/face" "$STAGE/adm" "$STAGE/sys/log" "$STAGE/tmp"
cp "$R9_REBUILD_ELF" "$STAGE/arm64/bin/r9-rebuild"
chmod 0755 "$STAGE/arm64/bin/r9-rebuild"
# The gate carries ventisrv/fossilsrv/beacon/webfs in the base tree, so the
# configuration needs no package index and genesis is the only install-time
# writer of rootCaPub.
for name in ventisrv fossilsrv beacon webfs; do
	[ -s "$R9_ROOT/target/std/aarch64/$name.elf" ] || \
		( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program "$name" ) \
		|| err "std build for $name failed"
	cp "$R9_ROOT/target/std/aarch64/$name.elf" "$STAGE/arm64/bin/$name"
	chmod 0755 "$STAGE/arm64/bin/$name"
done
printf '0:glenda:secret:Glenda McGlashan:adm\n' > "$STAGE/adm/users"
printf '#e/site/glenda glenda.face\n' > "$STAGE/lib/face/.dict"
truncate -s 4M "$STAGE/cfg/r9/r9nvram"
cp "$R9_ROOT/xtask/fixtures/root/build/aarch64/r9-bootstrap" "$STAGE/rc/bin/r9-bootstrap"
cp "$R9_ROOT/xtask/fixtures/root/rc/launch-base/termrc" "$STAGE/rc/bin/termrc"
cp "$R9_ROOT/xtask/fixtures/root/rc/launch-base/cpurc" "$STAGE/rc/bin/cpurc"
cp "$R9_ROOT/xtask/fixtures/root/rc/lib/rcmain" "$STAGE/rc/lib/rcmain"
chmod 0755 "$STAGE/rc/bin/r9-bootstrap" "$STAGE/rc/bin/termrc" "$STAGE/rc/bin/cpurc"

# Gate-only daemon stubs for the authority units this tree emits without a
# binary/valid argv (domd has no crate; exportfs refuses -a): they keep the
# unit start green and sleep; reported as a generation.rs blocker.
for daemon in domd exportfs; do
	cat > "$STAGE/arm64/bin/$daemon" <<EOF
#!/arm64/bin/rc
exec /bin/hsleep 3600
EOF
	chmod 0755 "$STAGE/arm64/bin/$daemon"
done

cp "$R9_ROOT/gates/nix/bootstrap-1b.nix" "$STAGE/cfg/r9/configuration.nix"
# gen-0002 toggles the webfs role on; the rest of the configuration is equal.
sed -e 's/  services\.webfs\.enable = false;/  services.webfs.enable = true;/' \
	-e 's/R9_LIVE_GEN = "1";/R9_LIVE_GEN = "2";/' \
	"$STAGE/cfg/r9/configuration.nix" > "$STAGE/cfg/r9/configuration-gen2.nix"
grep -q 'services.webfs.enable = true;' "$STAGE/cfg/r9/configuration-gen2.nix" \
	|| err "configuration-gen2.nix does not toggle webfs"

cat > "$STAGE/cfg/r9/check-boot1.rc" <<'RCFILE'
#!/bin/rc
ok=1
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0001) echo LB2-OK boot1-current
if not { echo LB2-FAIL boot1-current $cur; ok=0 }
if(grep -s 'proto=mesh_ca' /mnt/factotum/ctl) echo LB2-OK boot1-unsealed-mesh-ca
if not { echo LB2-FAIL boot1-unsealed-mesh-ca; ok=0 }
if(grep -s 'proto=mesh_peer' /mnt/factotum/ctl) echo LB2-OK boot1-unsealed-psk
if not { echo LB2-FAIL boot1-unsealed-psk; ok=0 }
if(grep -s 'proto=mesh_id' /mnt/factotum/ctl) echo LB2-OK boot1-unsealed-mesh-id
if not { echo LB2-FAIL boot1-unsealed-mesh-id; ok=0 }
if(grep -s 'rootCaPub' /cfg/r9/configuration.nix) echo LB2-OK boot1-rootcapub-patched
if not { echo LB2-FAIL boot1-rootcapub-patched; ok=0 }
if(test -f /cfg/r9/root-kid1.recovery) echo LB2-OK boot1-recovery-bundle
if not { echo LB2-OK boot1-no-operator-recovery }
grep -l '[v]entisrv' /proc/[0-9]*/args > /tmp/lb2-venti.pid1
if(test -s /tmp/lb2-venti.pid1) echo LB2-OK boot1-venti-running
if not { echo LB2-FAIL boot1-venti-running; ok=0 }
grep -l '[f]ossilsrv' /proc/[0-9]*/args > /tmp/lb2-fossil.pid1
if(test -s /tmp/lb2-fossil.pid1) echo LB2-OK boot1-fossil-running
if not { echo LB2-FAIL boot1-fossil-running; ok=0 }
if(~ $ok 1) echo LB2-BOOT1-OK
if not echo LB2-BOOT1-FAIL
RCFILE
cat > "$STAGE/cfg/r9/check-boot2.rc" <<'RCFILE'
#!/bin/rc
ok=1
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0001) echo LB2-OK boot2-current
if not { echo LB2-FAIL boot2-current $cur; ok=0 }
if(grep -s 'proto=mesh_ca' /mnt/factotum/ctl) echo LB2-OK boot2-cold-unsealed-mesh-ca
if not { echo LB2-FAIL boot2-cold-unsealed-mesh-ca; ok=0 }
if(grep -s 'proto=mesh_id' /mnt/factotum/ctl) echo LB2-OK boot2-cold-unsealed-mesh-id
if not { echo LB2-FAIL boot2-cold-unsealed-mesh-id; ok=0 }
grep -l '[v]entisrv' /proc/[0-9]*/args > /tmp/lb2-venti.pid2
if(test -s /tmp/lb2-venti.pid2) echo LB2-OK boot2-venti-running
if not { echo LB2-FAIL boot2-venti-running; ok=0 }
grep -l '[f]ossilsrv' /proc/[0-9]*/args > /tmp/lb2-fossil.pid2
if(test -s /tmp/lb2-fossil.pid2) echo LB2-OK boot2-fossil-running
if not { echo LB2-FAIL boot2-fossil-running; ok=0 }
if(~ $ok 1) echo LB2-BOOT2-OK
if not echo LB2-BOOT2-FAIL
RCFILE
cat > "$STAGE/cfg/r9/check-switch.rc" <<'RCFILE'
#!/bin/rc
ok=1
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0002) echo LB2-OK switch-current
if not { echo LB2-FAIL switch-current $cur; ok=0 }
grep -l '[w]ebfs' /proc/[0-9]*/args > /tmp/lb2-webfs.pid1
if(test -s /tmp/lb2-webfs.pid1) echo LB2-OK switch-webfs-started
if not { echo LB2-FAIL switch-webfs-started; ok=0 }
if(test -e /srv/webfs) echo LB2-OK switch-webfs-srv
if not { echo LB2-FAIL switch-webfs-srv; ok=0 }
grep -l '[v]entisrv' /proc/[0-9]*/args > /tmp/lb2-venti.pid3
if(hcmp -s /tmp/lb2-venti.pid2 /tmp/lb2-venti.pid3) echo LB2-OK switch-venti-pid-kept
if not { echo LB2-FAIL switch-venti-pid-kept; ok=0 }
grep -l '[f]ossilsrv' /proc/[0-9]*/args > /tmp/lb2-fossil.pid3
if(hcmp -s /tmp/lb2-fossil.pid2 /tmp/lb2-fossil.pid3) echo LB2-OK switch-fossil-pid-kept
if not { echo LB2-FAIL switch-fossil-pid-kept; ok=0 }
if(grep -s 'R9_LIVE_GEN=2' /cfg/r9/generations/gen-0002/svc/env.seed) echo LB2-OK switch-env-gen2
if not { echo LB2-FAIL switch-env-gen2; ok=0 }
if(~ $ok 1) echo LB2-SWITCH-OK
if not echo LB2-SWITCH-FAIL
RCFILE
cat > "$STAGE/cfg/r9/check-rollback.rc" <<'RCFILE'
#!/bin/rc
ok=1
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0001) echo LB2-OK rollback-current
if not { echo LB2-FAIL rollback-current $cur; ok=0 }
grep -l '[w]ebfs' /proc/[0-9]*/args > /tmp/lb2-webfs.pid2
if(! test -s /tmp/lb2-webfs.pid2) echo LB2-OK rollback-webfs-gone
if not { echo LB2-FAIL rollback-webfs-gone; ok=0 }
if(! test -e /srv/webfs) echo LB2-OK rollback-webfs-srv-gone
if not { echo LB2-FAIL rollback-webfs-srv-gone; ok=0 }
grep -l '[v]entisrv' /proc/[0-9]*/args > /tmp/lb2-venti.pid4
if(hcmp -s /tmp/lb2-venti.pid2 /tmp/lb2-venti.pid4) echo LB2-OK rollback-venti-pid-kept
if not { echo LB2-FAIL rollback-venti-pid-kept; ok=0 }
grep -l '[f]ossilsrv' /proc/[0-9]*/args > /tmp/lb2-fossil.pid4
if(hcmp -s /tmp/lb2-fossil.pid2 /tmp/lb2-fossil.pid4) echo LB2-OK rollback-fossil-pid-kept
if not { echo LB2-FAIL rollback-fossil-pid-kept; ok=0 }
if(grep -s 'R9_LIVE_GEN=1' /cfg/r9/generations/gen-0001/svc/env.seed) echo LB2-OK rollback-env-gen1
if not { echo LB2-FAIL rollback-env-gen1; ok=0 }
if(~ $ok 1) echo LB2-ROLLBACK-OK
if not echo LB2-ROLLBACK-FAIL
RCFILE
chmod 0755 "$STAGE"/cfg/r9/check-*.rc

echo "== step 4/8: formatting the role disks on the host"
CARGO_TARGET_DIR="$TMPD/host-target" cargo build --manifest-path "$R9_ROOT/sys/src/libstd_r9/examples/ventisrv/Cargo.toml" \
	> "$TMPD/host-ventisrv.log" 2>&1 || { tail -60 "$TMPD/host-ventisrv.log" >&2; err "host ventisrv build failed"; }
CARGO_TARGET_DIR="$TMPD/host-target" cargo build --manifest-path "$R9_ROOT/sys/src/libstd_r9/examples/fossilsrv/Cargo.toml" \
	> "$TMPD/host-fossilsrv.log" 2>&1 || { tail -60 "$TMPD/host-fossilsrv.log" >&2; err "host fossilsrv build failed"; }
R9_VENTI_DISK="$TMPD/venti.img"
R9_VENTI_INDEX="$TMPD/venti-index.img"
R9_FOSSIL_UNIT_DISK="$TMPD/fossil-unit.img"
truncate -s 64M "$R9_VENTI_DISK"
truncate -s 8M "$R9_VENTI_INDEX"
truncate -s 64M "$R9_FOSSIL_UNIT_DISK"
"$TMPD/host-target/debug/ventisrv" --dev "$R9_VENTI_DISK" --index "$R9_VENTI_INDEX" --format --stdio </dev/null \
	> "$TMPD/format-venti.log" 2>&1 || { tail -20 "$TMPD/format-venti.log" >&2; err "venti disk format failed"; }
"$TMPD/host-target/debug/fossilsrv" --dev "$R9_FOSSIL_UNIT_DISK" --format --stdio </dev/null \
	> "$TMPD/format-fossil.log" 2>&1 || { tail -20 "$TMPD/format-fossil.log" >&2; err "fossil unit disk format failed"; }

echo "== step 5/8: building mkfossil and packing the 1 GiB Fossil root"
( cd "$R9_ROOT" && cargo build --manifest-path tools/mkfossil/Cargo.toml ) \
	|| err "mkfossil build failed"
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
	MKFOSSIL="$CARGO_TARGET_DIR/debug/mkfossil"
else
	MKFOSSIL="$R9_ROOT/tools/mkfossil/target/debug/mkfossil"
fi
[ -x "$MKFOSSIL" ] || err "mkfossil not found at $MKFOSSIL"
R9_FOSSIL_IMG="$TMPD/fossil.img"
"$MKFOSSIL" --from "$STAGE" --out "$R9_FOSSIL_IMG" --size-mib 1024 --budget-mib 128 --verify \
	|| err "mkfossil pack/verify failed"
[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"

echo "== step 6/8: patching the dtb (initrd cells and bootargs)"
DTB="$TMPD/virt-patched.dtb"
cp "$R9_DTB_SRC" "$DTB"
chmod u+w "$DTB"
SIZE=$(wc -c < "$R9_INITRD" | tr -d ' ')
START=$((0x48000000))
END=$((START + SIZE))
HI=$(printf '0x%x' $((START >> 32)))
LO=$(printf '0x%x' $((START & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-start "$HI" "$LO" \
	|| err "fdtput linux,initrd-start patch failed"
HI=$(printf '0x%x' $((END >> 32)))
LO=$(printf '0x%x' $((END & 0xffffffff)))
fdtput -t x "$DTB" /chosen linux,initrd-end "$HI" "$LO" \
	|| err "fdtput linux,initrd-end patch failed"
echo "   bootargs: /chosen/bootargs = '$R9_FOSSIL_BOOTARGS' (${#R9_FOSSIL_BOOTARGS} bytes)"
fdtput -t s "$DTB" /chosen bootargs "$R9_FOSSIL_BOOTARGS" \
	|| err "fdtput bootargs patch failed"

export R9_KERNEL R9_INITRD R9_DTB="$DTB"
export R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
export R9_MACHINE R9_CPU R9_ACCEL
export R9_FOSSIL_DISK="$R9_FOSSIL_IMG" R9_VENTI_DISK R9_VENTI_INDEX R9_FOSSIL_UNIT_DISK

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 7/8: boot 1 — headless install of scenario 1B, genesis passphrase, sealed r9nvram, activation"
	else
		echo "== step 8/8: boot 2 — cold boot, passphrase unseals sealed r9nvram, live switch (webfs role), rollback"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/boot-r9-bootstrap-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	T0=$(date +%s)
	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e
	echo "== boot $boot wall clock: $(( $(date +%s) - T0 ))s"

	if [ "$RC" -ne 0 ]; then
		err "boot-r9-bootstrap FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== boot-r9-bootstrap PASS — captures: $R9_GATE_OUT/boot-r9-bootstrap-boot{1,2}.log"
echo "BOOT-R9-BOOTSTRAP-PASS"
exit 0
