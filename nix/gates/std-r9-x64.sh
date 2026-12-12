#!/usr/bin/env bash
# nix/gates/std-r9-x64.sh — the std gate: programs written with ordinary
# Rust `std` run on r9 (Phase 9, STD-01, STD-K05, STD-02, STD-03,
# STD-04, STD-05 and STD-06).
#
# The chain image — the one every x86_64 shell gate boots — carries
# /amd64/bin/rhello, an r9-built member (xtask/manifests/amd64/chain.toml;
# the owner's decision D-07 of 2026-11-29).  Assembling the image builds it
# first: the assembler runs `cargo xtask std` for every new rust member —
# the r9 overlay (sys/src/libstd_r9/overlay) applied to a copy of the
# pinned rust-src, cargo -Zbuild-std against it, and the ELF64 it links
# (plan 09-18: the kernel loads it by its program headers).
#
# gates/x86_64/std-r9.expect then boots the composed ISO at -smp 2 and proves:
#
#   * `/bin/rhello` prints its lines — the standard streams, the heap through
#     brk_, HashMap with the kernel's random keys, env::args() and
#     process::id() — exits cleanly, and rc prompts again;
#   * an argument reaches it (`2 argument(s)`);
#   * an exit code reaches rc's $status (7): the convention of D-06;
#   * `/bin/segtest` — a RAW program (no std, its own entry, the overlay's
#     syscall floor by path), the image's second r9-built member — carries
#     the segattach family's leg (plan 09-05, STD-K03): a stack with a
#     one-page read-only segment at its foot, a child dying by name on it,
#     segfree, a shared segment across a fork, the refusals, detach;
#   * `/bin/segshare` — the image's third r9-built member, raw as
#     segtest — carries the lazily shared segment's leg (plan 09-05b,
#     STD-K03): a shared segment twice the guest's memory is attached and
#     forked (the fork costs the pages resident, never the segment's size),
#     the child's writes are the parent's, the child's segfree frees the
#     page for the parent too, and the kernel says what each segment gave
#     back at its last handle's release;
#   * `/bin/ramfs` — a Harvey binary, the writable venue (plan 09-07,
#     STD-02): run bare, it mounts an in-memory 9P file server on /tmp,
#     where the chain's own /tmp (paqfs) has no create — and
#     `/bin/fstest`, the image's fourth r9-built member, its second with
#     std: 32 checks of std::fs, std::io and paths over that tree and the
#     kernel's devices (/dev, /env), IsTerminal by fd2path;
#   * `/bin/thrtest` — the image's fifth r9-built member, its third with
#     std — carries the thread leg (plan 09-08, STD-04): 16 checks of
#     `std::thread` and thread-local storage over rfork(RFPROC|RFMEM|RFNOWAIT)
#     and the Tos page — spawn, join, a thread-local per thread and its
#     destructor at its exit, a thread's thread; `#c/sysstat`, Plan 9's
#     (cons(3)), two lines at -smp 2 and `available_parallelism` answering
#     2, a write resetting the counts — and a detached thread
#     descending past its guard page: the kernel names its death by the
#     pid, and the family goes on to pass;
#   * `/bin/synctest` — the image's sixth r9-built member, its fourth with
#     std — carries the sync leg (plan 09-09, STD-04): 13 checks of
#     `std::sync` over upstream's futex-shaped locks, parked in the kernel's
#     rendezvous — Mutex, RwLock, Once and Condvar uncontended and under
#     eight or ten threads, a timed wait answered by a notify and one that
#     times out, a channel of eight senders and a timed receive's three
#     answers, park and unpark, and a note with SP forged into the heap or
#     rodata refused by the kernel's stack check while a note on a real
#     stack is answered `NCONT` (PROC-04); the queue a waker picks from is
#     checked on the host (xtask's `futex_waiters`), so here a lost waiter
#     is a stage's TIMEOUT and nothing else;
#   * `/bin/timetest` — the image's seventh r9-built member, its fifth with
#     std — carries the time leg (plan 09-10, STD-06): 11 checks of
#     `std::time` on the kernel's two clocks — `Instant` is the time-stamp
#     counter at the rate the kernel publishes in the Tos, `SystemTime` is
#     `#c/bintime`'s nanoseconds since the epoch — and of the kernel's
#     three writes to that file (cons(3): a set, a trim over a period,
#     the clock's rate; the clock left where it was found).  The driver
#     judges the
#     readings itself: the shortest of five 100 ms sleeps as each clock
#     read it (80 to 120 ms under KVM; the late bound 133 under TCG, where
#     a shared runner's load can hold every sleep), and the wall clock's
#     seconds past 2020;
#   * `/bin/proctest` — the image's eighth r9-built member, its sixth with
#     std — carries the process leg (plan 09-11, STD-05), run after the
#     sweep: 16 checks of `std::process`, `std::env` and pipes over a fork
#     and an exec — a child with every stream piped, a variable set and
#     one removed, and a directory of its own; a child writing on the
#     console it inherits; env_clear(); two children waited in the order
#     opposite to their exits; try_wait on a live child and a kill note
#     ending one that is running (the kernel's `note` line and the child's
#     exit message are stages, and the driver judges the time measured);
#     and twenty kills posted at once after the spawn, each the child's
#     end — plan 09-11's kernel half, landed 2026-12-05: the exec resets
#     its note machinery before its close-on-exec sweep; a child born with
#     descriptors 0, 1 and 2 alone spawns and awaits a child of its own;
#     and a status's message reaches a file — each stream sent to one by
#     the spawner, and the program run from rc with `> file`;
#     two failed spawns in the kernel's words; a child keeping no pipe
#     end but its own; output() draining 200 KiB from each of two pipes;
#     io::pipe(); `std::env` over /env; current_exe();
#   * `/bin/nettest` — the image's ninth r9-built member, its seventh with
#     std — carries the network leg (plan 09-12, STD-03): 15 checks of
#     `std::net` over the kernel's conversations — TcpListener, TcpStream
#     and UdpSocket through #I, on a venue the gate sets first because the
#     chain image attaches nothing at /net (ipifc's first conversation
#     cloned, the loopback medium bound, 127.0.0.1/8 and ::1 added) — the
#     echoes over v4 and v6 in lockstep with `shutdown(Write)` the peer's
#     end of file, 64 KiB through a write to a reader that only drains,
#     one listener taking two connections in turn, a clone, the refused
#     connect, the options the kernel has, a datagram truncated and the
#     whole one after it, eight in flight and a burst of thirty-two
#     measured behind a barrier on the heap (a thread's rfork copies the
#     stack it was spawned from), and the refusals: a socket's verb the
#     kernel has no word for, and a name where an address belongs —
#     each `ok` line a stage; the time to live and the burst's count are
#     the kernel's to give, read by shape and printed with the pass;
#   * `/bin/alloctest` — the image's tenth r9-built member, its eighth with
#     std — carries the allocator leg (plan 09-17, STD-06): 12 checks of
#     `std::alloc`'s large buffers, a layout of two mebibytes or more, in
#     whole pages of one `shared` segment the std attaches at a process's
#     first allocation (`SG_CEXEC`, so a child forked to exec starts the
#     new image without it) — grown in place from the untouched tail and
#     over a freed neighbour, cut in place with the pages cut off the
#     kernel's again, zeroed fresh and after a free, the pages of a freed
#     buffer back at once (the break never gives one back), above every
#     thread's stack, written by four threads and read by a fifth, crossed
#     from the heap's and back, a layout aligned above the page served by
#     the heap, 1,025 alive at once with the table of spans full, and the
#     fork's cost with 64 MiB of them alive against without (a fork
#     shares the segment where it copies the break's pages) — each `ok`
#     line a stage; the pages given back, the height above a stack and
#     the fork's ratio are read by shape and printed with the pass;
#   * `/bin/srvtest` — the image's eighteenth r9-built member, its tenth
#     with std — carries the service leg (plan 09-19, STD-02): 28 checks
#     — `std::os::fd` over the kernel's descriptors, `std::os::r9` over
#     its name space and its fork, and `r9-9p` as a service: a pipe
#     posted at /srv and mounted on /mnt, a server thread over an
#     in-memory tree, and std::fs through the mount, 64 KiB each way.  The
#     fork's two checks come first, while the program has the one thread;
#     the union directory's listing is the donor's (a bind's second
#     member is listed — here the environment's, the image having no
#     disk — plan 13-01's deferred item 1), and a mount leaves by the
#     file its service was posted at (deferred item 5), and the kernel's
#     end of a mounted pipe goes with the mount (deferred item 6) — each
#     `ok` line a stage, and a refusal's words the kernel's;
#   * `/bin/factotum` and `/bin/factotumtest` — the image's nineteenth and
#     twentieth r9-built members (plan 06-01, USER-05) — carry the factotum
#     leg (leg 4l): `/bin/factotum -s factotum` started from `rc`, followed
#     by 12 live checks in `/bin/factotumtest` over `/mnt/factotum`,
#     `/srv/factotest`, `ctl` masking, `pass`, `p9any` v1/v2 + `p9sk1` over
#     a loopback TCP mock `authsrv`, wrong-password disabling, tampered-
#     ticket refusal, `mkserverticket` fallback, `DMEXCL`, `-g` refusal, and
#     `#¤/caphash` -> `#¤/capuse` uid transition;
#   * `/bin/elftest` — the image's sixteenth r9-built member, raw —
#     carries the format's leg (plan 09-18, STD-K06): every member is an
#     ELF64 the kernel loads by its program headers, and this program
#     states the image it was made into — the data, the bss, the rodata,
#     the heap from the page after `_end`, and three permissions each a
#     child the kernel kills and the gate matches by the pid the program
#     printed — then patches copies of its own file in the ramfs /tmp
#     into each of the 25 images r9 does not run and requires the
#     kernel's words for each from the child that exec'd it, and last
#     runs the sound copy from /tmp.  The driver takes the rodata
#     writer's pc from the kernel's line and names it through the
#     image's symbols with the built xtask (`cargo xtask symbolize`):
#     `elftest::write_rodata`;
#   * `/amd64/bin/stdsuite` — the std's own suite (plan 09-13, STD-07), a
#     member of the chain image since that plan — is built here with the
#     rest and not run by this gate's driver: the suite gate
#     (nix/gates/std-suite-x64.sh, gates/x86_64/std-suite.expect) runs it
#     with `--test-threads 2`, and then upstream's own tests of the std
#     with it, from the suite image (`R9_STD_IMAGE` below).
#   * the exit sweep (plan 09-02, STD-K01): an rc function forks twice at
#     every level, so the boot sees 2,176 forks of echo — 128 more than the
#     2,048 process-table slots this kernel carries (q35churnshell's churn
#     profile) — and each prints its line: a slot is used again — and
#     proctest's thirteen spawns then run on that table.
#
# The leg asks the host for a boot and nothing more (the lesson of the
# large-memory job, 2026-11-29).
#
# Env contract:
#   R9_HARVEY_DIR_AMD64 REQUIRED — the read-only amd64 tree (harvey-tree-amd64).
#   R9_ROOT             the r9 checkout root (default $PWD).
#   R9_KERNEL_X64_PKG   REQUIRED — the kernel-x64 package store path.
#   R9_ISO_BUILDER      REQUIRED — r9's iso-builder executable.
#   R9_MKPAQFS          REQUIRED — the host mkpaqfs.
#   R9_GATE_OUT         output dir (default target/gates/std-r9-x64).
#   R9_STD_DRIVER       default $R9_ROOT/gates/x86_64/std-r9.expect.
#   R9_QEMU             default qemu-system-x86_64.
#   R9_ACCEL            kvm (default) | tcg — no silent downgrade.
#   R9_CPU              override the cpu model (default host/kvm, qemu64/tcg).
#   R9_MEM              guest RAM (default 1024M).
#   R9_XTASK            the built xtask (default $R9_ROOT/target/debug/xtask) — the symbolize leg
#   R9_STD_ELF          the ELF staged as /bin/elftest (default $R9_ROOT/target/std/x86_64/elftest.elf)
#   R9_STD_IMAGE        the image assembled and booted (default chain; a probe
#                       may name another manifest of xtask/manifests/amd64 —
#                       `suite`, plan 09-13: the chain's entries and upstream's
#                       own tests of the std under /t).
#
# usage: nix run .#boot-r9-std-x64   (from the r9 repo root)

set -euo pipefail

HARVEY="${R9_HARVEY_DIR_AMD64:-}"
R9_ROOT="${R9_ROOT:-$PWD}"
R9_GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/std-r9-x64}"

err() { echo "error: $*" >&2; exit 1; }

# --- step 0: the tree, checkout and driver contract --------------------

[ -n "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64 unset — run via the flake app (nix run .#boot-r9-std-x64), which exports the read-only amd64 tree"
[ -d "$HARVEY" ] || err "R9_HARVEY_DIR_AMD64=$HARVEY: not a directory (unrealised store path?)"
[ -f "$HARVEY/HARVEY-TREE" ] \
	|| err "$HARVEY does not look like the flake-built Harvey tree (missing HARVEY-TREE) — R9_HARVEY_DIR_AMD64 must name harvey-tree-amd64"

[ -f "$R9_ROOT/Cargo.toml" ] \
	|| err "R9_ROOT=$R9_ROOT is not an r9 checkout (missing Cargo.toml) — run the app from the r9 repo root"
[ -f "$R9_ROOT/xtask/manifests/amd64/chain.toml" ] \
	|| err "R9_ROOT/xtask/manifests/amd64/chain.toml is missing — the chain image manifest is part of this checkout"
[ -d "$R9_ROOT/sys/src/libstd_r9/overlay" ] \
	|| err "$R9_ROOT/sys/src/libstd_r9/overlay is missing — the r9 std overlay is part of this checkout"
R9_STD_DRIVER="${R9_STD_DRIVER:-$R9_ROOT/gates/x86_64/std-r9.expect}"
[ -f "$R9_STD_DRIVER" ] || err "R9_STD_DRIVER=$R9_STD_DRIVER: the std driver is missing"

# --- step 0: the kernel-package + builder + assembler contract ---------

for v in R9_KERNEL_X64_PKG R9_ISO_BUILDER R9_MKPAQFS; do
	[ -n "${!v:-}" ] \
		|| err "$v unset — run via the flake app (nix run .#boot-r9-std-x64), which exports the r9 supply"
done
[ -d "$R9_KERNEL_X64_PKG" ] || err "R9_KERNEL_X64_PKG $R9_KERNEL_X64_PKG: not a directory (unrealised store path?)"

R9_KERNEL="$R9_KERNEL_X64_PKG/kernel-x64.elf"
if [ ! -f "$R9_KERNEL" ]; then
	R9_KERNEL=$(find "$R9_KERNEL_X64_PKG" -name 'kernel-x64.elf' -type f 2>/dev/null | head -1 || true)
fi
[ -n "$R9_KERNEL" ] && [ -f "$R9_KERNEL" ] || err "kernel-x64.elf not found under $R9_KERNEL_X64_PKG"

[ -f "$R9_ISO_BUILDER" ] && [ -x "$R9_ISO_BUILDER" ] \
	|| err "R9_ISO_BUILDER $R9_ISO_BUILDER: not an executable file (want <pkg>/bin/r9-iso-builder)"
[ -f "$R9_MKPAQFS" ] && [ -x "$R9_MKPAQFS" ] \
	|| err "R9_MKPAQFS $R9_MKPAQFS: not an executable file (want <pkg>/bin/mkpaqfs)"

R9_MEM="${R9_MEM:-1024M}"
export R9_MEM

# --- step 0b: accel selection (no silent downgrade) --------------------

R9_ACCEL="${R9_ACCEL:-kvm}"
case "$R9_ACCEL" in
	kvm)
		[ -e /dev/kvm ] || err "/dev/kvm absent and R9_ACCEL=$R9_ACCEL — no silent downgrade: set R9_ACCEL=tcg explicitly for the TCG fallback"
		R9_CPU="${R9_CPU:-host}"
		;;
	tcg)
		R9_CPU="${R9_CPU:-qemu64}"
		;;
	*) err "R9_ACCEL=$R9_ACCEL: want kvm|tcg" ;;
esac

export KERNDATE="${KERNDATE:-$(date +%s)}"

echo "== r9 tree:      $HARVEY"
echo "== r9 root:      $R9_ROOT"
echo "== gate output:  $R9_GATE_OUT"
echo "== kernel:       $R9_KERNEL"
echo "== iso-builder:  $R9_ISO_BUILDER"
echo "== shape:        q35 accel=$R9_ACCEL cpu=$R9_CPU mem=$R9_MEM"
echo "== workload:     /bin/rhello — a program with ordinary std — /bin/segtest — a raw program on the segattach family — /bin/segshare — a raw program on the lazily shared segment — /bin/fstest — std::fs over a ramfs on /tmp and the kernel's devices — /bin/thrtest — std::thread and thread-locals — /bin/synctest — std::sync — /bin/timetest — std::time — /bin/proctest — std::process, std::env and pipes — the exit sweep of 2,176 forks — /bin/nettest — std::net over the kernel's conversations — and /bin/alloctest — std::alloc's large buffers over a shared segment — /bin/srvtest — std::os::fd, std::os::r9 and a Rust 9P service mounted by the kernel — /bin/factotum and /bin/factotumtest — Rust factotum over r9 9P, loopback TCP authsrv and #¤/capuse — /bin/semrace — semacquire and semrelease under contention — and /bin/elftest — the image of an ELF64, its loads' bytes and permissions, a fault named through the symbols and the 25 images the kernel does not run (the chain image's r9-built members)"

# --- step 1: the chain image, with its r9-built member ----------------

R9_STD_IMAGE="${R9_STD_IMAGE:-chain}"
mkdir -p "$R9_GATE_OUT"
echo "== step 1/3: assembling image $R9_STD_IMAGE (cargo xtask image --arch x86-64 --image $R9_STD_IMAGE; the assembler builds the rust members first)"
( cd "$R9_ROOT" && cargo xtask image --arch x86-64 --image "$R9_STD_IMAGE" ) \
	|| err "$R9_STD_IMAGE image assembly failed (the engine's diagnostics are above; tree: $HARVEY)"
IMAGE_PAQ="$R9_ROOT/target/images/x86_64/$R9_STD_IMAGE.paq"
[ -s "$IMAGE_PAQ" ] || err "$IMAGE_PAQ missing/empty after assembly (the $R9_STD_IMAGE manifest bakes it)"
echo "== image ok: $IMAGE_PAQ"

# The symbolize leg's two inputs: the xtask step 1 just built, and the ELF
# it staged as /bin/elftest (the same bytes, so the same addresses).
R9_XTASK="${R9_XTASK:-$R9_ROOT/target/debug/xtask}"
R9_STD_ELF="${R9_STD_ELF:-$R9_ROOT/target/std/x86_64/elftest.elf}"
[ -x "$R9_XTASK" ] || err "R9_XTASK=$R9_XTASK is not executable (cargo xtask leaves the xtask binary there)"
[ -s "$R9_STD_ELF" ] || err "R9_STD_ELF=$R9_STD_ELF missing/empty after assembly (the chain manifest names it)"

# --- step 2: compose the ISO ---------------------------------------------

TMPD=$(mktemp -d "$R9_GATE_OUT/run.XXXXXX")
R9_RUN_TAG="r9x64std-$$-$(date +%s)"
export R9_RUN_TAG
# shellcheck disable=SC2329  # invoked via trap below
cleanup() {
	status=$?
	pkill -f "[q]emu-system-x86_64.*${R9_RUN_TAG}" 2>/dev/null || true
	rm -rf "$TMPD"
	exit "$status"
}
trap cleanup EXIT

echo "== step 2/3: composing the ISO (r9's iso-builder: kernel + chain.paq as /boot/bootfs.paq)"
"$R9_ISO_BUILDER" "$R9_KERNEL" "$TMPD" "$IMAGE_PAQ" bootfs.paq \
	|| err "iso-builder failed (the kernel/builder contract is r9's; R9_KERNEL_X64_PKG/R9_ISO_BUILDER name this run's inputs)"
R9_ISO="$TMPD/boot.iso"
[ -s "$R9_ISO" ] || err "$R9_ISO missing/empty after the iso-builder"

# --- step 3: the expect-driven leg --------------------------------------

R9_STD_LOG="${R9_STD_LOG:-$R9_GATE_OUT/std-r9-x64.log}"
R9_QEMU="${R9_QEMU:-qemu-system-x86_64}"

rm -f "$R9_STD_LOG"

echo "== step 3/3: the std leg ($R9_STD_DRIVER)"
echo "== capture: $R9_STD_LOG"

export R9_ISO R9_STD_LOG R9_QEMU R9_XTASK R9_STD_ELF
export R9_MACHINE=q35 R9_CPU R9_ACCEL

set +e
expect "$R9_STD_DRIVER"
RC=$?
set -e

if [ "$RC" -ne 0 ]; then
	err "std FAILED (the driver named the stage on stderr; capture: $R9_STD_LOG)"
fi
echo "== std PASS — capture retained at $R9_STD_LOG"
exit 0
