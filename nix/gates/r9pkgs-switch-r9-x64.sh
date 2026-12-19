#!/usr/bin/env bash
# Live x86_64 Fossil + Venti declarative package switch & rollback gate
# (R3), booted through the launch base (LB-1): the aarch64 gate's twin.
#
# Boots the minimal boot-fossil ISO (BIOS) over one persistent 1 GiB
# Fossil image (#S/sdF0/data) with the boot string naming
# /rc/bin/r9-bootstrap:
# a root with no generation gets gen-0001 by `r9-rebuild install` from the
# boot string's r9_config (a signed R9PKG01 index and Venti CAS store are
# staged in the root), and init's /rc/bin/termrc — the launch base's own —
# starts `r9-rebuild boot-activate`, the activation and the resident
# supervisor at /srv/r9-sup.ctl.  The network the hand-written termrc used
# to configure is the configuration's boot.preActivationCommands.
#
#   boot 1  the bootstrap's install, the hooks, the units started by the
#           activation; then, through the supervisor: a test the watchdog
#           reverts, the gen-0002 upgrade (updated bar Venti score, paint
#           removed, clock added), a rollback to gen-0001, a test that is
#           confirmed, and the rollback that leaves gen-0001 for boot 2.
#   boot 2  hard kill, reboot: gen-0001 is activated again, discover runs
#           under the supervisor, and the rollback persisted; then the
#           generation whose middle activation script fails is switched to.
#   boot 3  the failing hook stops the activation at `r9-system: FAIL
#           system.activationScripts/b-middle`: no units, no supervisor, and
#           the shell that follows rolls back in-process.
#
# Each boot's wall clock is printed.  The driver is
# gates/x86_64/r9pkgs-switch-r9.expect.
#
# Env contract:
#   R9_KERNEL_X64_PKG   kernel-x64 package (default: nix build .#kernel-x64).
#   R9_ISO_BUILDER      the ISO builder (default: nix build .#iso-builder).
#   R9_GATE_OUT         default <root>/target/gates/r9pkgs-switch-r9.
#   R9_MEM              default 1024M.
#   R9_ACCEL            kvm (the default), or tcg.
#   R9_PKG_SIGNING_SEED optional 64-hex seed passed to xtask pkg-publish.
#
# usage: nix develop -c nix/gates/r9pkgs-switch-r9.sh   (from the r9 repo root)

set -euo pipefail

R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/r9pkgs-switch-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

[ -f "$R9_ROOT/Cargo.toml" ] || err "R9_ROOT=$R9_ROOT is not an r9 checkout"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] || err "chain.toml missing"
[ -f "$R9_ROOT/xtask/manifests/amd64/boot-fossil.toml" ] || err "boot-fossil.toml missing"

R9_SMOKE_DRIVER="${R9_SMOKE_DRIVER:-$R9_ROOT/gates/x86_64/r9pkgs-switch-r9.expect}"
[ -f "$R9_SMOKE_DRIVER" ] || err "R9_SMOKE_DRIVER=$R9_SMOKE_DRIVER missing"

if [ -z "${R9_KERNEL_X64_PKG:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_KERNEL_X64_PKG unset and nix unavailable — run via nix run .#boot-r9-r9pkgs-switch-x64"
	echo "== resolving R9_KERNEL_X64_PKG (nix build .#kernel-x64)"
	R9_KERNEL_X64_PKG=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#kernel-x64 ) \
		|| err "nix build .#kernel-x64 failed"
fi
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG not a directory"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

if [ -z "${R9_ISO_BUILDER:-}" ]; then
	command -v nix >/dev/null 2>&1 \
		|| err "R9_ISO_BUILDER unset and nix unavailable — run via nix run .#boot-r9-r9pkgs-switch-x64"
	echo "== resolving R9_ISO_BUILDER (nix build .#iso-builder)"
	_iso_pkg=$( cd "$R9_ROOT" && nix build --no-link --print-out-paths .#iso-builder ) \
		|| err "nix build .#iso-builder failed"
	R9_ISO_BUILDER="$_iso_pkg/bin/r9-iso-builder"
fi
[ -x "$R9_ISO_BUILDER" ] || err "R9_ISO_BUILDER not executable"

R9_MEM="${R9_MEM:-1024M}"
export R9_MEM

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=kvm — set R9_ACCEL=tcg explicitly"
		R9_CPU="${R9_CPU:-host}"
		;;
	tcg)
		R9_CPU="${R9_CPU:-qemu64}"
		;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac

echo "== r9 root:     $R9_ROOT"
echo "== gate output: $R9_GATE_OUT"
echo "== kernel:      $R9_KERNEL"
echo "== iso-builder: $R9_ISO_BUILDER"
echo "== shape:       q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM smp=2"
echo "== disks:       one 1 GiB Fossil image — virtio-blk-pci-non-transitional at slot 3 (#S/sdF0/data)"
echo "== initrd:      boot-fossil.paq (boot, fossilsrv, paqfs only), on the ISO"
echo "== boots:       3 over one Fossil image, QEMU killed outright after each"

mkdir -p "$R9_GATE_OUT"

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9swx64-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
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

# The launch base's boot string: the bootstrap in place of init, and the
# configuration a root with no generation is installed from.  (A boot string
# is 256 bytes and 32 pairs at most, on both architectures.)
R9_FOSSIL_BOOTARGS="${R9_FOSSIL_BOOTARGS:-bootargs=fossil!#S/sdF0/data fossilbudget=128 init=/rc/bin/r9-bootstrap -t r9_config=/cfg/r9/configuration-gen1.nix}"

echo "== step 1/9: building r9-rebuild and the chain/boot-fossil images"
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program r9-rebuild ) \
	|| err "r9-rebuild std build failed"
R9_STAGE_SRC="$R9_ROOT/target/images/x86_64/chain.stage"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image chain ) \
	|| err "chain image assembly failed"
[ -d "$R9_STAGE_SRC" ] || err "$R9_STAGE_SRC missing after assembly"
[ -x "$R9_STAGE_SRC/amd64/bin/rc" ] || err "$R9_STAGE_SRC has no amd64/bin/rc"
R9_INITRD="$R9_ROOT/target/images/x86_64/boot-fossil.paq"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image boot-fossil ) \
	|| err "boot-fossil image assembly failed"
[ -s "$R9_INITRD" ] || err "$R9_INITRD missing/empty after assembly"
R9_REBUILD_ELF="$R9_ROOT/target/std/x86_64/r9-rebuild.elf"
[ -s "$R9_REBUILD_ELF" ] || err "$R9_REBUILD_ELF missing after std build"

echo "== step 1b/8: ensuring the r9pkgs crate ELFs used by the gate are built"
ELF_CRATES="boot fossilsrv paqfs mount bind rc cat coreutils archivetools auxtools devtools doctools fstools nettools migd migctl r9-git guitools bar paint vwhois webfs crlsync"
for crate in $ELF_CRATES; do
	if [ ! -s "$R9_ROOT/target/std/x86_64/$crate.elf" ]; then
		echo "== building missing $crate.elf"
		( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program "$crate" ) \
			|| err "std build for $crate failed"
	fi
done
mkdir -p "$TMPD/elfs"
for crate in $ELF_CRATES; do
	ln -sf "$R9_ROOT/target/std/x86_64/$crate.elf" "$TMPD/elfs/$crate.elf"
done

echo "== step 2/9: publishing two signed R9PKG01 indexes and Venti blobs"
export R9_PKG_SIGNING_SEED="${R9_PKG_SIGNING_SEED:-}"
SIGN_ARGS=()
if [ -n "${R9_PKG_SIGNING_SEED}" ]; then
	SIGN_ARGS=(--signing-seed "$R9_PKG_SIGNING_SEED")
fi
PKG_ONLY="boot,fossilsrv,paqfs,mount,bind,rc,cat,coreutils,archivetools,auxtools,devtools,doctools,fstools,nettools,migd,migctl,r9-git,stats,bar,paint,vwhois,webfs,clock,crlsync"
( cd "$R9_ROOT" && cargo xtask pkg-publish --arch x86-64 --only "$PKG_ONLY" \
	--elf-dir "$TMPD/elfs" --out "$TMPD/pkgs.idx" --venti-dir "$TMPD/venti" "${SIGN_ARGS[@]}" ) \
	> "$TMPD/publish1.log" 2>&1 || { tail -80 "$TMPD/publish1.log" >&2; err "pkg-publish gen1 failed"; }
PUBKEY=$(sed -n 's/.*pubkey=\([0-9a-f]\{64\}\).*/\1/p' "$TMPD/publish1.log" | tail -1)
[ -n "$PUBKEY" ] || { tail -20 "$TMPD/publish1.log" >&2; err "pkg-publish gen1: pubkey not found"; }
echo "== pkg-publish gen1 pubkey=$PUBKEY"
cp "$R9_ROOT/target/std/x86_64/bar.elf" "$TMPD/bar-gen2.elf"
printf '\nr9pkgs gen2 Venti score variant\n' >> "$TMPD/bar-gen2.elf"
( cd "$R9_ROOT" && cargo xtask pkg-publish --arch x86-64 --only "$PKG_ONLY" \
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

echo "== step 3/9: assembling the persistent root stage with R9PKG01 index and Venti store"
STAGE="$TMPD/stage"
cp -a "$R9_STAGE_SRC" "$STAGE"
mkdir -p "$STAGE/cfg/r9/pkgs-store" "$STAGE/mnt/web" "$STAGE/lib/face" "$STAGE/adm" "$STAGE/sys/log" "$STAGE/tmp"
cp "$R9_REBUILD_ELF" "$STAGE/amd64/bin/r9-rebuild"
chmod 0755 "$STAGE/amd64/bin/r9-rebuild"
# The chain tree has no `test`: the bootstrap's one word of shell logic is
# `test -e`, so coreutils' is put where it looks (aarch64's bootfs has it).
( cd "$R9_ROOT" && cargo xtask std --arch x86-64 --program coreutils ) \
	|| err "coreutils std build failed"
cp "$R9_ROOT/target/std/x86_64/coreutils.elf" "$STAGE/amd64/bin/test"
# Nor `hcmp`, which every check script compares binaries with: coreutils'
# cmp under the name aarch64's bootfs gives it (the first run of
# 2026-12-19 stopped at `GEN1-FAIL bar-blake3` for want of it).
cp "$R9_ROOT/target/std/x86_64/coreutils.elf" "$STAGE/amd64/bin/hcmp"
chmod 0755 "$STAGE/amd64/bin/test" "$STAGE/amd64/bin/hcmp"
# Nor `ip/ipconfig`: the chain carries it as hipconfig, and the
# configurations' pre-activation hook names it as aarch64's base tree does.
mkdir -p "$STAGE/amd64/bin/ip"
cp "$R9_ROOT/target/std/x86_64/nettools.elf" "$STAGE/amd64/bin/ip/ipconfig"
chmod 0755 "$STAGE/amd64/bin/ip/ipconfig"
for needed in rc bind cat echo init; do
	[ -x "$STAGE/amd64/bin/$needed" ] || [ -x "$STAGE/amd64/$needed" ] \
		|| err "the chain stage has no amd64/bin/$needed: the bootstrap cannot run"
done
[ -f "$STAGE/rc/lib/rcmain" ] || err "the chain stage has no rc/lib/rcmain"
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
  # The activation's hooks (LB-1), each printing a marker: the network the
  # gate's hand-written termrc used to configure, and nothing else.
  boot.preActivationCommands = [
    "echo LB1-HOOK pre"
    "bind -a '#l' /net"
    "bind -a '#I' /net"
    "/bin/ip/ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2"
  ];
  system.activationScripts = {
    net = "echo LB1-HOOK script-net";
    say = "echo LB1-HOOK script-say";
  };
  boot.postBootCommands = [ "echo LB1-HOOK post" ];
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
  boot.preActivationCommands = [ "echo LB1-HOOK pre" ];
  system.activationScripts = {
    net = "echo LB1-HOOK script-net";
    say = "echo LB1-HOOK script-say";
  };
  boot.postBootCommands = [ "echo LB1-HOOK post" ];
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

# The launch base's own rc files (LB-1): the bootstrap boot execs, and the
# termrc/cpurc init's first rc round runs, which start the activation.  The
# base tree's stock termrc and cpurc are not touched: these replace them in
# this image alone.
cp "$R9_ROOT/xtask/fixtures/root/build/x86_64/r9-bootstrap" "$STAGE/rc/bin/r9-bootstrap"
cp "$R9_ROOT/xtask/fixtures/root/rc/launch-base/termrc" "$STAGE/rc/bin/termrc"
cp "$R9_ROOT/xtask/fixtures/root/rc/launch-base/cpurc" "$STAGE/rc/bin/cpurc"
chmod 0755 "$STAGE/rc/bin/r9-bootstrap" "$STAGE/rc/bin/termrc" "$STAGE/rc/bin/cpurc"

# Three activation scripts, each printing a marker; the middle one fails.
# They run in name order, so the names carry their places: a-first,
# b-middle, c-last.  (Named first, middle, last, `last` ran BEFORE the
# failing one — the x86_64 twin's second run, 2026-12-19.)
# (gen-0001's configuration with its hooks replaced.)
sed -e '/^  # The activation.s hooks (LB-1)/,+1d' \
    -e '/^  boot\.preActivationCommands = \[$/,/^  };$/d' \
    -e '/^  boot\.postBootCommands = \[/d' \
    -e 's/^  time\.timeZone = "America\/New_York";$/  time.timeZone = "America\/New_York";\n  system.activationScripts = {\n    a-first = "echo HOOKLEG first";\n    b-middle = "echo HOOKLEG middle; exit failed-on-purpose";\n    c-last = "echo HOOKLEG last";\n  };/' \
    "$STAGE/cfg/r9/configuration-gen1.nix" > "$STAGE/cfg/r9/configuration-hookfail.nix"
grep -q 'HOOKLEG middle' "$STAGE/cfg/r9/configuration-hookfail.nix" \
	|| err "configuration-hookfail.nix: the scripts were not substituted"
if grep -q 'LB1-HOOK' "$STAGE/cfg/r9/configuration-hookfail.nix"; then
	err "configuration-hookfail.nix still carries gen-0001's hooks"
fi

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
# While the watchdog's test runs: gen-0002's binaries are bound, the pointer
# has not moved, and discover kept its pid.
sed -e "s/@BAR2@/$BAR2/g" -e "s/@CLOCK2@/$CLOCK2/g" <<'RCFILE' > "$STAGE/cfg/r9/check-test.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo TEST-OK bar-gen2
if not { echo TEST-FAIL bar-gen2; ok=0 }
if(hcmp -s /bin/clock /cfg/r9/pkgs-store/@CLOCK2@) echo TEST-OK clock
if not { echo TEST-FAIL clock; ok=0 }
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0001) echo TEST-OK current-unmoved
if not { echo TEST-FAIL current-unmoved; ok=0 }
grep -l discover /proc/[0-9]*/args > /tmp/discover.pidt
if(hcmp -s /tmp/discover.pid1 /tmp/discover.pidt) echo TEST-OK daemon-pid-kept
if not { echo TEST-FAIL daemon-pid-kept; ok=0 }
if(~ $ok 1) echo TEST-CHECKS-OK
if not echo TEST-CHECKS-FAIL
RCFILE
sed -e "s/@BAR1@/$BAR1/g" -e "s/@BAR2@/$BAR2/g" -e "s/@PAINT1@/$PAINT1/g" <<'RCFILE' > "$STAGE/cfg/r9/check-rollback.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/generations/gen-0001/sw/amd64/bin/bar) echo ROLLBACK-OK bar-gen1-sw
if not { echo ROLLBACK-FAIL bar-gen1-sw; ok=0 }
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo ROLLBACK-OK bar-gen1-blake3
if not { echo ROLLBACK-FAIL bar-gen1-blake3; ok=0 }
if(! hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo ROLLBACK-OK bar-not-gen2
if not { echo ROLLBACK-FAIL bar-not-gen2; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/generations/gen-0001/sw/amd64/bin/paint) echo ROLLBACK-OK paint-restored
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
# This run's answer is its own file: `$1` tells two runs of this file
# apart.  On a Fossil root `>` cannot overwrite — the kernel's create(2) of
# a name that exists opens it with OTRUNC, and the server refuses that —
# so a second run would compare the first one's file.
grep -l discover /proc/[0-9]*/args > /tmp/discover.pid3$1
if(hcmp -s /tmp/discover.pid1 /tmp/discover.pid3$1) echo ROLLBACK-OK daemon-pid-kept
if not { echo ROLLBACK-FAIL daemon-pid-kept; ok=0 }
if(~ $ok 1) echo ROLLBACK-CHECKS-OK
if not echo ROLLBACK-CHECKS-FAIL
RCFILE
sed -e "s/@BAR1@/$BAR1/g" -e "s/@BAR2@/$BAR2/g" -e "s/@PAINT1@/$PAINT1/g" <<'RCFILE' > "$STAGE/cfg/r9/check-reboot.rc"
#!/bin/rc
ok=1
if(hcmp -s /bin/bar /cfg/r9/generations/gen-0001/sw/amd64/bin/bar) echo REBOOT-OK bar-gen1-sw
if not { echo REBOOT-FAIL bar-gen1-sw; ok=0 }
if(hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR1@) echo REBOOT-OK bar-gen1-blake3
if not { echo REBOOT-FAIL bar-gen1-blake3; ok=0 }
if(! hcmp -s /bin/bar /cfg/r9/pkgs-store/@BAR2@) echo REBOOT-OK bar-not-gen2
if not { echo REBOOT-FAIL bar-not-gen2; ok=0 }
if(hcmp -s /bin/paint /cfg/r9/generations/gen-0001/sw/amd64/bin/paint) echo REBOOT-OK paint-restored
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
# The generation's units run under the resident supervisor (LB-1).
if(test -e /srv/r9-sup.ctl) echo REBOOT-OK supervisor-posted
if not { echo REBOOT-FAIL supervisor-posted; ok=0 }
grep -l discover /proc/[0-9]*/args > /tmp/discover.pid4
if(test -s /tmp/discover.pid4) echo REBOOT-OK discover-under-supervisor
if not { echo REBOOT-FAIL discover-under-supervisor; ok=0 }
if(~ $ok 1) echo REBOOT-CHECKS-OK
if not echo REBOOT-CHECKS-FAIL
RCFILE
cat > "$STAGE/cfg/r9/check-hookfail.rc" <<'RCFILE'
#!/bin/rc
# Boot 3: the activation stopped at the middle script.
ok=1
cur=`{cat /cfg/r9/current}
if(~ $cur gen-0005) echo HOOKFAIL-OK current
if not { echo HOOKFAIL-FAIL current $cur; ok=0 }
if(! test -e /srv/r9-sup.ctl) echo HOOKFAIL-OK no-supervisor
if not { echo HOOKFAIL-FAIL supervisor-posted; ok=0 }
ps > /tmp/hookfail.ps
if(! grep -s discover /tmp/hookfail.ps) echo HOOKFAIL-OK no-discover
if not { echo HOOKFAIL-FAIL discover-running; ok=0 }
if(! grep -s crlsync /tmp/hookfail.ps) echo HOOKFAIL-OK no-crlsync
if not { echo HOOKFAIL-FAIL crlsync-running; ok=0 }
if(test -x /bin/bar) echo HOOKFAIL-OK binaries-bound
if not { echo HOOKFAIL-FAIL binaries-bound; ok=0 }
if(~ $ok 1) echo HOOKFAIL-CHECKS-OK
if not echo HOOKFAIL-CHECKS-FAIL
RCFILE
chmod 0755 "$STAGE/cfg/r9/check-hookfail.rc"

echo "== step 4/9: building tools/mkfossil"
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
# 1 GiB, 16,128 super-blocks of 64 KiB.  (Before LB-1 the image was 512 MiB,
# 8,064 blocks, for a boot that staged one generation.)  The three boots stage
# five, and a unit that cannot start is respawned and logged on the root: on a
# Fossil root every write also rewrites each directory on its path, as a whole
# 64 KiB block.  At 512 MiB the store filled in boot 2, while gen-0005 was
# staged (run of 2026-12-19 09:03).
echo "== step 5/9: packing the stage into 1 GiB fossil.img with --verify"
"$MKFOSSIL" --from "$STAGE" --out "$R9_FOSSIL_IMG" --size-mib 1024 --budget-mib 128 --verify \
	|| err "mkfossil pack/verify failed"
[ -s "$R9_FOSSIL_IMG" ] || err "$R9_FOSSIL_IMG missing/empty"

echo "== step 6/9: composing the ISO from boot-fossil.paq"
echo "   bootargs: $R9_FOSSIL_BOOTARGS (${#R9_FOSSIL_BOOTARGS} bytes)"
R9_ISO_APPEND="$R9_FOSSIL_BOOTARGS"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" --append="$R9_ISO_APPEND" "$R9_INITRD" bootfs.paq \
	|| err "iso-builder failed"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty"

export R9_ISO R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"
export R9_MACHINE=q35 R9_CPU R9_ACCEL
export R9_FOSSIL_DISK="$R9_FOSSIL_IMG"

for boot in 1 2 3; do
	case "$boot" in
		1) echo "== step 7/8: boot 1 — the bootstrap's install, the activation, the supervisor's legs ($R9_SMOKE_DRIVER)" ;;
		2) echo "== step 8/8: boot 2 — hard-kill reboot: gen-0001 activated again, discover under the supervisor" ;;
		3) echo "== step 9/9: boot 3 — the failing activation script: no units, no supervisor" ;;
	esac
	R9_SMOKE_LOG="$R9_GATE_OUT/r9pkgs-switch-r9-x64-boot$boot.log"
	rm -f "$R9_SMOKE_LOG"
	export R9_SMOKE_LOG R9_FOSSIL_BOOT=$boot
	echo "== capture: $R9_SMOKE_LOG"

	T0=$(date +%s)
	set +e
	expect "$R9_SMOKE_DRIVER"
	RC=$?
	set -e
	echo "== boot $boot wall clock: $(( $(date +%s) - T0 ))s"

	if [ "$RC" -ne 0 ]; then
		err "r9pkgs-switch-r9-x64 FAILED at boot $boot (capture: $R9_SMOKE_LOG, run directory: $TMPD)"
	fi
done

echo "== r9pkgs-switch-r9-x64 PASS — captures: $R9_GATE_OUT/r9pkgs-switch-r9-x64-boot{1,2,3}.log"
echo "R9PKGS-SWITCH-X64-PASS"
exit 0
