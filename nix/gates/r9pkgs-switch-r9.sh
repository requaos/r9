#!/usr/bin/env bash
# Live arm64 Fossil + Venti declarative package switch & rollback gate (R3).
#
# Boots the minimal boot-fossil initrd over one persistent 512 MiB Fossil
# image (#S/sdF0/data), runs r9-rebuild against a signed R9PKG01 index and
# Venti CAS store staged in the root, installs gen-0001, upgrades to
# gen-0002 (updated bar Venti score, paint removed, clock added), rolls
# back to gen-0001, hard-kills QEMU, then boots the same image again to
# prove the rollback persisted.  The driver is
# gates/aarch64/r9pkgs-switch-r9.expect.
#
# Env contract:
#   R9_KERNEL_PKG       kernel-virt package (default: nix build .#kernel-virt).
#   R9_GATE_OUT         default <root>/target/gates/r9pkgs-switch-r9.
#   R9_MEM              default 1024M.
#   R9_ACCEL            auto (hvf on darwin-arm64, else tcg), kvm, or tcg.
#   R9_GICV2=1          the v1.0 reference shape.
#   R9_PKG_SIGNING_SEED optional 64-hex seed passed to xtask pkg-publish.
#
# usage: nix develop -c nix/gates/r9pkgs-switch-r9.sh   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/r9pkgs-switch-r9}"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/arm64/bootfs.toml" ] || err "bootfs.toml missing"
[ -f "$R9_ROOT/xtask/manifests/arm64/boot-fossil.toml" ] || err "boot-fossil.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/aarch64/r9pkgs-switch-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

if [ -z "${R9_KERNEL_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_KERNEL_PKG unset and nix unavailable — run via nix develop or nix run .#boot-r9-fossil-root"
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

if [ "${R9_GICV2:-0}" = "1" ]; then
	R9_ACCEL=tcg
	R9_MACHINE="virt,gic-version=2"
	R9_CPU=cortex-a72
	R9_DTB_NAME=virt-gicv2.dtb
else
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
fi
if [ "$R9_ACCEL" = "kvm" ]; then
	[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
fi

R9_DTB_SRC="$R9_KERNEL_PKG/aarch64/lib/$R9_DTB_NAME"
if [ ! -f "$R9_DTB_SRC" ]; then
	R9_DTB_SRC=$(find "$R9_KERNEL_PKG" -name "$R9_DTB_NAME" -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_DTB_SRC" ] && [ -f "$R9_DTB_SRC" ] || err "$R9_DTB_NAME not found under $R9_KERNEL_PKG"

echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== dtb:         $R9_DTB_SRC"
echo "== shape:       $R9_MACHINE accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== disks:       one 512 MiB Fossil root image — virtio-blk-pci-non-transitional at slot 3 (#S/sdF0/data)"
echo "== initrd:      boot-fossil.paq (boot, fossilsrv, paqfs only)"
echo "== boots:       2 over one Fossil image, QEMU killed outright after boot 1"

mkdir -p "$R9_GATE_OUT"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9sw-$$-$(date +%s)"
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

score_of() {
	awk -F'\t' -v name="$1" '$1 == "pkg" && $2 == name { print $4; exit }' "$2"
}

echo "== step 1/8: building r9-rebuild and the bootfs/boot-fossil images"
( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program r9-rebuild ) \
	|| err "r9-rebuild std build failed"
R9_STAGE_SRC="$R9_ROOT/target/images/aarch64/bootfs.stage"
if [ ! -d "$R9_STAGE_SRC" ] || [ ! -x "$R9_STAGE_SRC/arm64/bin/rc" ]; then
	( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image bootfs ) \
		|| err "bootfs image assembly failed"
fi
[ -d "$R9_STAGE_SRC" ] || err "$R9_STAGE_SRC missing after assembly"
R9_INITRD="$R9_ROOT/target/images/aarch64/boot-fossil.paq"
( cd "$R9_ROOT" && cargo xtask image --arch aarch64 --image boot-fossil ) \
	|| err "boot-fossil image assembly failed"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"
R9_REBUILD_ELF="$R9_ROOT/target/std/aarch64/r9-rebuild.elf"
[ -s "$R9_REBUILD_ELF" ] || err "$R9_REBUILD_ELF missing after std build"

echo "== step 1b/8: ensuring the r9pkgs crate ELFs used by the gate are built"
ELF_CRATES="boot fossilsrv paqfs mount bind rc cat coreutils archivetools auxtools devtools doctools fstools nettools migd migctl r9-git guitools bar paint vwhois webfs crlsync"
for crate in $ELF_CRATES; do
	if [ ! -s "$R9_ROOT/target/std/aarch64/$crate.elf" ]; then
		echo "== building missing $crate.elf"
		( cd "$R9_ROOT" && cargo xtask std --arch aarch64 --program "$crate" ) \
			|| err "std build for $crate failed"
	fi
done
mkdir -p "$TMPD/elfs"
for crate in $ELF_CRATES; do
	ln -sf "$R9_ROOT/target/std/aarch64/$crate.elf" "$TMPD/elfs/$crate.elf"
done

echo "== step 2/8: publishing two signed R9PKG01 indexes and Venti blobs"
export R9_PKG_SIGNING_SEED="${R9_PKG_SIGNING_SEED:-}"
SIGN_ARGS=()
if [ -n "${R9_PKG_SIGNING_SEED}" ]; then
	SIGN_ARGS=(--signing-seed "$R9_PKG_SIGNING_SEED")
fi
PKG_ONLY="boot,fossilsrv,paqfs,mount,bind,rc,cat,coreutils,archivetools,auxtools,devtools,doctools,fstools,nettools,migd,migctl,r9-git,stats,bar,paint,vwhois,webfs,clock,crlsync"
( cd "$R9_ROOT" && cargo xtask pkg-publish --arch aarch64 --only "$PKG_ONLY" \
	--elf-dir "$TMPD/elfs" --out "$TMPD/pkgs.idx" --venti-dir "$TMPD/venti" "${SIGN_ARGS[@]}" ) \
	> "$TMPD/publish1.log" 2>&1 || { tail -80 "$TMPD/publish1.log" >&2; err "pkg-publish gen1 failed"; }
PUBKEY=$(sed -n 's/.*pubkey=\([0-9a-f]\{64\}\).*/\1/p' "$TMPD/publish1.log" | tail -1)
[ -n "$PUBKEY" ] || { tail -20 "$TMPD/publish1.log" >&2; err "pkg-publish gen1: pubkey not found"; }
echo "== pkg-publish gen1 pubkey=$PUBKEY"
cp "$R9_ROOT/target/std/aarch64/bar.elf" "$TMPD/bar-gen2.elf"
printf '\nr9pkgs gen2 Venti score variant\n' >> "$TMPD/bar-gen2.elf"
( cd "$R9_ROOT" && cargo xtask pkg-publish --arch aarch64 --only "$PKG_ONLY" \
	--elf-dir "$TMPD/elfs" --out "$TMPD/pkgs-gen2.idx" --venti-dir "$TMPD/venti" \
	--override "bar=0.2.0:$TMPD/bar-gen2.elf" "${SIGN_ARGS[@]}" ) \
	> "$TMPD/publish2.log" 2>&1 || { tail -80 "$TMPD/publish2.log" >&2; err "pkg-publish gen2 failed"; }
PUBKEY2=$(sed -n 's/.*pubkey=\([0-9a-f]\{64\}\).*/\1/p' "$TMPD/publish2.log" | tail -1)
[ -n "$PUBKEY2" ] || { tail -20 "$TMPD/publish2.log" >&2; err "pkg-publish gen2: pubkey not found"; }
[ "$PUBKEY" = "$PUBKEY2" ] || err "gen1/gen2 signing pubkeys differ ($PUBKEY vs $PUBKEY2)"

BAR1=$(score_of bar "$TMPD/pkgs.idx")
BAR2=$(score_of bar "$TMPD/pkgs-gen2.idx")
PAINT1=$(score_of paint "$TMPD/pkgs.idx")
CLOCK2=$(score_of clock "$TMPD/pkgs-gen2.idx")
[ -n "$BAR1" ] && [ -n "$BAR2" ] && [ "$BAR1" != "$BAR2" ] || err "bar scores invalid ($BAR1 / $BAR2)"
[ -n "$PAINT1" ] && [ -n "$CLOCK2" ] || err "paint/clock scores missing"
echo "== bar gen1 score=$BAR1"
echo "== bar gen2 score=$BAR2"

echo "== step 3/8: assembling the persistent root stage with R9PKG01 index and Venti store"
STAGE="$TMPD/stage"
cp -a "$R9_STAGE_SRC" "$STAGE"
mkdir -p "$STAGE/cfg/r9/pkgs-store" "$STAGE/mnt/web" "$STAGE/lib/face" "$STAGE/adm" "$STAGE/sys/log" "$STAGE/tmp"
cp "$R9_REBUILD_ELF" "$STAGE/arm64/bin/r9-rebuild"
chmod 0755 "$STAGE/arm64/bin/r9-rebuild"
cp "$TMPD/pkgs.idx" "$STAGE/cfg/r9/pkgs.idx"
cp "$TMPD/pkgs-gen2.idx" "$STAGE/cfg/r9/pkgs-gen2.idx"
for name in boot fossilsrv paqfs mount bind rc cat \
	coreutils archivetools auxtools devtools doctools fstools nettools \
	migd migctl r9-git stats bar paint vwhois webfs clock crlsync; do
	for idx in "$TMPD/pkgs.idx" "$TMPD/pkgs-gen2.idx"; do
		sc=$(score_of "$name" "$idx")
		[ -n "$sc" ] || err "package $name missing from index $idx"
		[ -s "$TMPD/venti/$sc" ] || err "Venti blob $sc for $name missing"
		cp "$TMPD/venti/$sc" "$STAGE/cfg/r9/pkgs-store/$sc"
	done
done
printf '0:glenda:secret:Glenda McGlashan:adm\n' > "$STAGE/adm/users"
printf '#e/site/glenda glenda.face\n' > "$STAGE/lib/face/.dict"

cat > "$STAGE/cfg/r9/configuration-gen1.nix" <<NIX
{ config, lib, pkgs, ... }:
{
  networking = { sysname = "pkg01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "$PUBKEY";
  };
  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 128;
  };
  services.fossil.indexPartition = "#S/sdF0/data";
  services.cpu.migration = {
    enable = true;
    maxConcurrentIn = 2;
    listenAddr = "0.0.0.0:17039";
    mode = "sim";
    maxPreCopyRounds = 6;
    stopAndCopyThresholdPages = 128;
    cutoverDeadlineMs = 1500;
    allowV3Principal = true;
    evacuateOnDrain = true;
  };
  services.desktop.bar = {
    enable = false;
    position = "tl";
    separator = " | ";
    width = 240;
    dateFormat = "%H:%M";
    showSysstat = true;
    showSwap = false;
  };
  services.webfs = {
    enable = false;
    mountPoint = "/mnt/web";
    srvName = "webfs";
    userAgent = "r9-live/1.0";
    timeoutMs = 15000;
    maxRedirects = 8;
  };
  programs.git = {
    enable = true;
    geometricFactor = 4;
    packCacheMiB = 32;
    allowFullRepack = false;
    defaultBranch = "main";
    userName = "Glenda";
    userEmail = "glenda@r9.local";
  };
  time.timeZone = "America/New_York";
  environment.variables = {
    R9_LIVE_GEN = "1";
    PATH = "/bin";
  };
  environment.systemPackages = with pkgs; [
    coreutils archivetools auxtools devtools doctools fstools nettools
    migd migctl r9-git stats bar paint vwhois webfs
  ];
  system.pkgIndex = "/cfg/r9/pkgs.idx";
  system.stateVersion = "2026.12";
}
NIX
cat > "$STAGE/cfg/r9/configuration-gen2.nix" <<NIX
{ config, lib, pkgs, ... }:
{
  networking = { sysname = "pkg01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "$PUBKEY";
  };
  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 256;
  };
  services.fossil.indexPartition = "#S/sdF0/data";
  services.cpu.migration = {
    enable = true;
    maxConcurrentIn = 4;
    listenAddr = "0.0.0.0:17039";
    mode = "live";
    maxPreCopyRounds = 8;
    stopAndCopyThresholdPages = 256;
    cutoverDeadlineMs = 2000;
    allowV3Principal = true;
    evacuateOnDrain = true;
  };
  services.desktop.bar = {
    enable = false;
    position = "tr";
    separator = " | ";
    width = 300;
    dateFormat = "%H:%M";
    showSysstat = true;
    showSwap = true;
  };
  services.webfs = {
    enable = false;
    mountPoint = "/mnt/web";
    srvName = "webfs";
    userAgent = "r9-live/2.0";
    timeoutMs = 30000;
    maxRedirects = 4;
  };
  programs.git = {
    enable = true;
    geometricFactor = 8;
    packCacheMiB = 64;
    allowFullRepack = false;
    defaultBranch = "main";
    userName = "Glenda";
    userEmail = "glenda@r9.local";
  };
  time.timeZone = "UTC";
  environment.variables = {
    R9_LIVE_GEN = "2";
    PATH = "/bin";
  };
  environment.systemPackages = with pkgs; [
    coreutils archivetools auxtools devtools doctools fstools nettools
    migd migctl r9-git stats bar vwhois webfs clock
  ];
  system.pkgIndex = "/cfg/r9/pkgs-gen2.idx";
  system.stateVersion = "2026.12";
}
NIX

cat > "$STAGE/rc/bin/termrc" <<'RCFILE'
#!/bin/rc
bind -a '#l' /net
bind -a '#I' /net
/arm64/bin/ip/ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2
if(test -e /cfg/r9/current){
	cur=`{cat /cfg/r9/current}
	if(~ $#cur 1) bind -b /cfg/r9/generations/$cur/sw/arm64/bin /bin
}
exec rc -i
RCFILE
chmod 0755 "$STAGE/rc/bin/termrc"

sed -e "s/@BAR1@/$BAR1/g" -e "s/@PAINT1@/$PAINT1/g" <<'RCFILE' > "$STAGE/cfg/r9/check-gen1.rc"
#!/bin/rc
ok=1
for(b in migd migctl git stats bar paint vwhois webfs){
	if(! test -x /bin/$b){
		echo GEN1-FAIL missing-/bin/$b
		ok=0
	}
}
if(~ $ok 1) echo GEN1-OK binaries
migd --version > /tmp/migd.ver
if(grep -s '^migd 0\.1\.0$' /tmp/migd.ver) echo GEN1-OK migd-version
if not { echo GEN1-FAIL migd-version; ok=0 }
migctl --version > /tmp/migctl.ver
if(grep -s '^migctl 0\.1\.0$' /tmp/migctl.ver) echo GEN1-OK migctl-version
if not { echo GEN1-FAIL migctl-version; ok=0 }
git --version > /tmp/git.ver
if(grep -s '^r9-git version 0\.1\.0' /tmp/git.ver) echo GEN1-OK git-version
if not { echo GEN1-FAIL git-version; ok=0 }
vwhois -p glenda > /tmp/vwhois.out
if(grep -s 'glenda@#e/site' /tmp/vwhois.out) echo GEN1-OK vwhois-address
if not { echo GEN1-FAIL vwhois-address; ok=0 }
if(grep -s 'Glenda McGlashan' /tmp/vwhois.out) echo GEN1-OK vwhois-principal
if not { echo GEN1-FAIL vwhois-principal; ok=0 }
webfs -m /mnt/web
ls /mnt/web > /tmp/web.out
if(grep -s 'clone' /tmp/web.out) echo GEN1-OK webfs-mount
if not { echo GEN1-FAIL webfs-mount; ok=0 }
cat /dev/sysstat > /tmp/live.stats
cat /dev/swap >> /tmp/live.stats
stats /tmp/live.stats > /tmp/stats.out
if(grep -s '^cpus [1-9][0-9]* busy [0-9]*% swap [0-9]*%$' /tmp/stats.out) echo GEN1-OK stats-live
if not { echo GEN1-FAIL stats-live; ok=0 }
bar --once > /tmp/bar.out
if(grep -s 'cpu [0-9]*%' /tmp/bar.out) echo GEN1-OK bar-cpu
if not { echo GEN1-FAIL bar-cpu; ok=0 }
if(grep -s 'ram [0-9]*%' /tmp/bar.out) echo GEN1-OK bar-ram
if not { echo GEN1-FAIL bar-ram; ok=0 }
if(grep -s 'swap [0-9]*%' /tmp/bar.out) echo GEN1-OK bar-swap
if not { echo GEN1-FAIL bar-swap; ok=0 }
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo GEN1-OK bar-blake3
if not { echo GEN1-FAIL bar-blake3; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/pkgs-store/@PAINT1@) echo GEN1-OK paint-blake3
if not { echo GEN1-FAIL paint-blake3; ok=0 }
for(p in migd migctl r9-git stats bar paint vwhois webfs){
	if(! grep -s $p /cfg/r9/generations/gen-0001/pkgs.lock){
		echo GEN1-FAIL lock-$p
		ok=0
	}
}
if(~ $ok 1) echo GEN1-OK lock
if(grep -s 'America/New_York' /cfg/r9/generations/gen-0001/svc/timezone) echo GEN1-OK timezone
if not { echo GEN1-FAIL timezone; ok=0 }
if(grep -s 'R9_LIVE_GEN=1' /cfg/r9/generations/gen-0001/svc/env.seed) echo GEN1-OK env-seed
if not { echo GEN1-FAIL env-seed; ok=0 }
if(grep -s 'fossilbudget=128' /cfg/r9/generations/gen-0001/svc/plan9.ini.frag) echo GEN1-OK plan9-root
if not { echo GEN1-FAIL plan9-root; ok=0 }
if(grep -s 'geometricFactor=4' /cfg/r9/generations/gen-0001/svc/git.cfg) echo GEN1-OK git-cfg
if not { echo GEN1-FAIL git-cfg; ok=0 }
grep -l discover /proc/[0-9]*/args > /tmp/discover.pid1
if(test -s /tmp/discover.pid1) echo GEN1-OK daemon-running
if not { echo GEN1-FAIL daemon-running; ok=0 }
if(~ $ok 1) echo GEN1-CHECKS-OK
if not echo GEN1-CHECKS-FAIL
RCFILE
sed -e "s/@BAR1@/$BAR1/g" -e "s/@BAR2@/$BAR2/g" -e "s/@CLOCK2@/$CLOCK2/g" <<'RCFILE' > "$STAGE/cfg/r9/check-gen2.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo GEN2-OK bar-new-blake3
if not { echo GEN2-FAIL bar-new-blake3; ok=0 }
if(! hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo GEN2-OK bar-changed
if not { echo GEN2-FAIL bar-changed; ok=0 }
if(! test -e /bin/paint) echo GEN2-OK paint-removed
if not { echo GEN2-FAIL paint-removed; ok=0 }
if(test -x /bin/clock) echo GEN2-OK clock-added
if not { echo GEN2-FAIL clock-added; ok=0 }
if(hcmp -s /bin/clock /cfg/r9/pkgs-store/@CLOCK2@) echo GEN2-OK clock-blake3
if not { echo GEN2-FAIL clock-blake3; ok=0 }
if(grep -s '^clock ' /cfg/r9/generations/gen-0002/pkgs.lock) echo GEN2-OK lock-clock
if not { echo GEN2-FAIL lock-clock; ok=0 }
if(! grep -s '^paint ' /cfg/r9/generations/gen-0002/pkgs.lock) echo GEN2-OK lock-paint-gone
if not { echo GEN2-FAIL lock-paint-gone; ok=0 }
bar --once > /tmp/bar2.out
if(grep -s 'cpu [0-9]*%' /tmp/bar2.out) echo GEN2-OK bar-runs
if not { echo GEN2-FAIL bar-runs; ok=0 }
if(grep -s 'UTC' /cfg/r9/generations/gen-0002/svc/timezone) echo GEN2-OK timezone-switched
if not { echo GEN2-FAIL timezone-switched; ok=0 }
if(grep -s 'R9_LIVE_GEN=2' /cfg/r9/generations/gen-0002/svc/env.seed) echo GEN2-OK env-switched
if not { echo GEN2-FAIL env-switched; ok=0 }
if(grep -s 'fossilbudget=256' /cfg/r9/generations/gen-0002/svc/plan9.ini.frag) echo GEN2-OK plan9-root-switched
if not { echo GEN2-FAIL plan9-root-switched; ok=0 }
if(grep -s 'geometricFactor=8' /cfg/r9/generations/gen-0002/svc/git.cfg) echo GEN2-OK git-cfg-switched
if not { echo GEN2-FAIL git-cfg-switched; ok=0 }
grep -l discover /proc/[0-9]*/args > /tmp/discover.pid2
if(hcmp -s /tmp/discover.pid1 /tmp/discover.pid2) echo GEN2-OK daemon-pid-kept
if not { echo GEN2-FAIL daemon-pid-kept; ok=0 }
if(~ $ok 1) echo GEN2-CHECKS-OK
if not echo GEN2-CHECKS-FAIL
RCFILE
sed -e "s/@BAR1@/$BAR1/g" -e "s/@BAR2@/$BAR2/g" -e "s/@PAINT1@/$PAINT1/g" <<'RCFILE' > "$STAGE/cfg/r9/check-rollback.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/generations/gen-0001/sw/arm64/bin/bar) echo ROLLBACK-OK bar-gen1-sw
if not { echo ROLLBACK-FAIL bar-gen1-sw; ok=0 }
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo ROLLBACK-OK bar-gen1-blake3
if not { echo ROLLBACK-FAIL bar-gen1-blake3; ok=0 }
if(! hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo ROLLBACK-OK bar-not-gen2
if not { echo ROLLBACK-FAIL bar-not-gen2; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/generations/gen-0001/sw/arm64/bin/paint) echo ROLLBACK-OK paint-restored
if not { echo ROLLBACK-FAIL paint-restored; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/pkgs-store/@PAINT1@) echo ROLLBACK-OK paint-blake3
if not { echo ROLLBACK-FAIL paint-blake3; ok=0 }
if(! test -e /bin/clock) echo ROLLBACK-OK clock-gone
if not { echo ROLLBACK-FAIL clock-gone; ok=0 }
if(grep -s 'America/New_York' /cfg/r9/generations/gen-0001/svc/timezone) echo ROLLBACK-OK timezone-restored
if not { echo ROLLBACK-FAIL timezone-restored; ok=0 }
if(grep -s 'R9_LIVE_GEN=1' /cfg/r9/generations/gen-0001/svc/env.seed) echo ROLLBACK-OK env-restored
if not { echo ROLLBACK-FAIL env-restored; ok=0 }
if(grep -s 'fossilbudget=128' /cfg/r9/generations/gen-0001/svc/plan9.ini.frag) echo ROLLBACK-OK plan9-root-restored
if not { echo ROLLBACK-FAIL plan9-root-restored; ok=0 }
grep -l discover /proc/[0-9]*/args > /tmp/discover.pid3
if(hcmp -s /tmp/discover.pid1 /tmp/discover.pid3) echo ROLLBACK-OK daemon-pid-kept
if not { echo ROLLBACK-FAIL daemon-pid-kept; ok=0 }
if(~ $ok 1) echo ROLLBACK-CHECKS-OK
if not echo ROLLBACK-CHECKS-FAIL
RCFILE
sed -e "s/@BAR1@/$BAR1/g" -e "s/@BAR2@/$BAR2/g" -e "s/@PAINT1@/$PAINT1/g" <<'RCFILE' > "$STAGE/cfg/r9/check-reboot.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/generations/gen-0001/sw/arm64/bin/bar) echo REBOOT-OK bar-gen1-sw
if not { echo REBOOT-FAIL bar-gen1-sw; ok=0 }
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo REBOOT-OK bar-gen1-blake3
if not { echo REBOOT-FAIL bar-gen1-blake3; ok=0 }
if(! hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo REBOOT-OK bar-not-gen2
if not { echo REBOOT-FAIL bar-not-gen2; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/generations/gen-0001/sw/arm64/bin/paint) echo REBOOT-OK paint-restored
if not { echo REBOOT-FAIL paint-restored; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/pkgs-store/@PAINT1@) echo REBOOT-OK paint-blake3
if not { echo REBOOT-FAIL paint-blake3; ok=0 }
if(! test -e /bin/clock) echo REBOOT-OK clock-gone
if not { echo REBOOT-FAIL clock-gone; ok=0 }
if(test -d /cfg/r9/generations/gen-0001) echo REBOOT-OK gen1-tree
if not { echo REBOOT-FAIL gen1-tree; ok=0 }
if(test -d /cfg/r9/generations/gen-0002) echo REBOOT-OK gen2-retained
if not { echo REBOOT-FAIL gen2-retained; ok=0 }
if(grep -s 'R9_LIVE_GEN=1' /cfg/r9/generations/gen-0001/svc/env.seed) echo REBOOT-OK env-persisted
if not { echo REBOOT-FAIL env-persisted; ok=0 }
if(~ $ok 1) echo REBOOT-CHECKS-OK
if not echo REBOOT-CHECKS-FAIL
RCFILE

echo "== step 4/8: building tools/mkfossil"
( cd "$R9_ROOT" && cargo build --manifest-path tools/mkfossil/Cargo.toml ) \
	|| err "mkfossil build failed"
if [ -n "${CARGO_TARGET_DIR:-}" ]; then
	MKFOSSIL="$CARGO_TARGET_DIR/debug/mkfossil"
else
	MKFOSSIL="$R9_ROOT/tools/mkfossil/target/debug/mkfossil"
fi
[ -x "$MKFOSSIL" ] || err "mkfossil not found at $MKFOSSIL"
echo "== mkfossil: $MKFOSSIL"

R9_FOSSIL_IMG="$TMPD/fossil.img"
echo "== step 5/8: packing the stage into 512 MiB fossil.img with --verify"
"$MKFOSSIL" --from "$STAGE" --out "$R9_FOSSIL_IMG" --size-mib 512 --budget-mib 128 --verify \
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
R9_FOSSIL_BOOTARGS="${R9_FOSSIL_BOOTARGS:-bootargs=fossil!#S/sdF0/data fossilbudget=128}"
echo "   bootargs: /chosen/bootargs = '$R9_FOSSIL_BOOTARGS'"
fdtput -t s "$DTB" /chosen bootargs "$R9_FOSSIL_BOOTARGS" \
	|| err "fdtput bootargs patch failed"

export R9_KERNEL R9_INITRD R9_DTB="$DTB"
export R9_QEMU="${R9_QEMU:-qemu-system-aarch64}"
export R9_MACHINE R9_CPU R9_ACCEL
export R9_FOSSIL_DISK="$R9_FOSSIL_IMG"

for boot in 1 2; do
	if [ "$boot" = 1 ]; then
		echo "== step 7/8: boot 1 — gen-0001 install, gen-0002 upgrade, rollback, hard kill ($R9_SMOKE_DRIVER)"
	else
		echo "== step 8/8: boot 2 — hard-kill reboot: verify rollback persistence"
	fi
	R9_SMOKE_LOG="$R9_GATE_OUT/r9pkgs-switch-r9-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_FOSSIL_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e

	if [ "$RC" -ne 0 ]; then
		err "r9pkgs-switch-r9 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== r9pkgs-switch-r9 PASS — captures: $R9_GATE_OUT/r9pkgs-switch-r9-boot1.log, $R9_GATE_OUT/r9pkgs-switch-r9-boot2.log"
echo "R9PKGS-SWITCH-PASS"
exit 0
