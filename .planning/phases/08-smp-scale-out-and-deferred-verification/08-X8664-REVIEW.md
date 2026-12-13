# Phase 8 — the x86_64 review of 2026-12-12: `SMP-10` scale-out, the `06-08` x86_64 leg, WINDOWS `#25`

**Date:** 2026-12-12
**Branch:** `review-1212` (worktree `target/ap-debug/wt-0608`), on `main` at `b812b5a3`.
**Commits:** `b812b5a3` on `main` — the two x86_64 guests name the non-transitional NIC; `6802b16b` on this branch — the legacy 9P gate's hostfwd port and second serial; this record on top of them.
**Venue:** 12th Gen Intel(R) Core(TM) i7-1260P, 30 GiB of memory, 16 logical processors, QEMU 11.1.2 under KVM and under TCG; `/dev/kvm` open to this user; Linux 7.4.0-rc6.

---

## 1. What was asked, and the shape of the work

Three items were put to review: WINDOWS `#66` (live `#25`), the `06-08` / `DIST-15` x86_64 leg, and the `SMP-10` x86_64 scale-out.  Four decisions were the owner's:

1. The `#66` control is skipped.
2. The re-baseline is 25 runs each at `-smp 1`, `4` and `8` — and the committed shape, `-smp 2`, 50 times, the triage plan's own extension (`08-WINDOWS-TRIAGE.md` §4, step 1).
3. The perfbench is in.
4. The full set of x86_64 certified stream gates is in: positive, CRL and re-key.

In parallel, each in its own worktree: the two-VM mesh gate and the legacy 9P gate (lane M), the `SMP-10` evidence at the pin (lane S), the three stream gates' matrix (lane G), and CI's own runs read through the sign-in.  `#25` stays `waived` whatever the series says — the ledger is the owner's to change — and the series' close criterion is the plan's: 50 of 50 clean, or a root cause with a pin and 25 of 25.

### `main` moved under the review

While the lanes ran the owner had `main` pulled down ("a kernel fix that I want you to pull down"): `b812b5a3` to `b300bc56`, 7 commits.

| commit | subject |
|--------|---------|
| `b300bc56` | merge: land Phase 12 Wave 1 manifest swaps |
| `92095d91` | ventitest: record its r9-rbac dependency in the lock |
| `d27f6e38` | swap(wave1): init and boot |
| `efab1d57` | swap(wave1): ramfs and paqfs |
| `d758c404` | swap(wave1): nettools ipconfig |
| `f94b2007` | swap(wave1): coreutils ps, seq, sort and awk, and wc |
| `76606453` | arch: keep pinned user pages resident under the second-chance clock |

The swap commits change every gate image and the fix changes the kernel, so the host-alone work was re-pinned rather than run against the old tip.  `x/conductor2.sh`, in this order and nothing beside, after every lane had ended and a quiet minute: one run of the stress gate at `b300bc56`, alone — the series does not start on a tip whose committed shape is not clean; the perfbench, its after side `b300bc56` and its before side `2148463b` (the same tip without the per-CPU accounting, a temp commit that is never to land; the two differ by `c7379d2b`'s patch alone, by patch-id); then the `#25` series.  The first conductor, pinned at `b812b5a3`, was stopped by hand before its window opened and ran nothing.

---

## 2. WINDOWS `#25` (legacy `#66`) — the re-baseline series

The series runs alone on the host, in one pinned tree, each leg stopping at its own first run that is not a clean pass (`PASS` is the driver's `ALL STAGES PASS`; `FIRE` is the `#66` signature, the boot chain back on the serial after the prompt; `OTHER` quotes the line that ended it).

Before it, one run of the same gate at `b300bc56` alone — rc 0, 0m38, PASS counted 9 tcpblast: done:

```
run	rc	secs	verdict	note
001	0	38	PASS	counted 9 tcpblast: done
```

| shape | planned | clean | verdict |
|-------|--------:|------:|---------|
| `-smp 2` | 50 | 50 | CLEAN 50/50 (-smp 2) — every run ALL STAGES PASS |
| `-smp 1` | 25 | 25 | CLEAN 25/25 (-smp 1) — every run ALL STAGES PASS |
| `-smp 4` | 25 | 25 | CLEAN 25/25 (-smp 4) — every run ALL STAGES PASS |
| `-smp 8` | 25 | 0 | STOPPED at run 1 of 25 (-smp 8): OTHER	Boot failed: could not read the boot disk |

The `-smp 8` row's verdict quotes that leg's table as it was written, and its note is wrong.  `Boot failed: could not read the boot disk` is SeaBIOS trying the hard disk this image has not got, before it boots the DVD: a line of every boot of it, and the passing runs at `-smp 2` and `-smp 4` carry it too.  `series.sh`'s classifier looked for the word `failed` first and never reached the driver's own line.  The run's verdict is the driver's: `TIMEOUT at stage: burst-wait` (`x/series-smp8/run-001/run.out`).  The table is left as it was written; §3 is about that run.

Two legs were run after it, for that wedge.  The diagnostic leg is the same gate, image, kernel and shape, on a copy of the driver that holds its first stalled guest (kept running, its serial still read) until released, with the burst's budget at 120 s and QEMU given a gdb stub; it goes on to its last run whatever a run says.  Its control is the same at `b812b5a3`, the tip before the kernel fix, with neither the hold nor the stub (`x/series-diag.sh`; each leg's `venue.txt` carries its driver's hash).  After the two, the gate was run at the two tips alternately, a run a leg (`x/interleave.sh`); §3.2 reads it.

| leg | tip | runs | clean | stalled | how it ended |
|------|------|-----:|------:|--------:|--------------|
| the diagnostic leg (`-smp 8`) | `b300bc56` | 25 | 6 | 19 | END 25 runs (-smp 8): 6 PASS, 19 not PASS |
| the control leg (`-smp 8`) | `b812b5a3` | 8 | 6 | 2 | END 8 runs (-smp 8): 6 PASS, 2 not PASS |
| the alternation, one run a leg (`series-x8i<k>`) | `b300bc56` | 8 | 4 | 4 | §3.2 has the pairs |
| the alternation, one run a leg (`series-p8i<k>`) | `b812b5a3` | 8 | 1 | 7 | §3.2 has the pairs |

Each leg's venue, as its runner wrote it before the first run:

```
-- -smp 2 (smp2)
date:       2026-12-12T16:35:44-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        1.40, 1.74, 1.93
shape:      -smp 2, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=50
start:      2026-12-12T16:35:44-05:00
end:        2026-12-12T16:59:37-05:00
-- -smp 1 (smp1)
date:       2026-12-12T16:59:40-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        2.27, 3.15, 3.11
shape:      -smp 1, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=25
start:      2026-12-12T16:59:40-05:00
end:        2026-12-12T17:12:35-05:00
-- -smp 4 (smp4)
date:       2026-12-12T17:12:37-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        2.94, 3.06, 3.00
shape:      -smp 4, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=25
start:      2026-12-12T17:12:38-05:00
end:        2026-12-12T17:25:26-05:00
-- -smp 8 (smp8)
date:       2026-12-12T17:25:29-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        4.10, 3.95, 3.50
shape:      -smp 8, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=25
start:      2026-12-12T17:25:29-05:00
end:        2026-12-12T18:10:51-05:00
-- -smp 8h (smp8h)
date:       2026-12-12T18:32:09-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        1.95, 2.12, 3.56
shape:      -smp 8, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=25, the leg does not stop at a failure
stub:       R9_QEMU_APPEND=-chardev socket,id=gdb0,path=/tmp/ss-gdb-smp8h.sock,server=on,wait=off -gdb chardev:gdb0 (unconnected until the hold is rea
start:      2026-12-12T18:32:09-05:00
end:        2026-12-12T19:33:05-05:00
-- -smp 8pin (smp8pin)
date:       2026-12-12T19:33:36-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-smp10
commit:     b812b5a309ffa44ecb1b9396facb8618499c1f73 (fix(gates): the x86_64 two-guest and legacy gates name the NIC the ker)
kernel:     /nix/store/4lrnv93p8f1yfd350v94nzipy8qmlm9f-r9-kernel-x64-b812b5a
kernel sha: e50dc646e5df4bd633fb38282b817789e5e713347d024e6bdacd0519b55ada41
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        6.33, 7.82, 8.73
shape:      -smp 8, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=8, the leg does not stop at a failure
stub:       none
start:      2026-12-12T19:33:36-05:00
end:        2026-12-12T19:41:31-05:00
```

Every run's own line:

```
-- -smp 2 (smp2)
run	rc	secs	verdict	note
001	0	28	PASS	counted 9 tcpblast: done
002	0	28	PASS	counted 9 tcpblast: done
003	0	28	PASS	counted 9 tcpblast: done
004	0	28	PASS	counted 9 tcpblast: done
005	0	29	PASS	counted 9 tcpblast: done
006	0	29	PASS	counted 9 tcpblast: done
007	0	29	PASS	counted 9 tcpblast: done
008	0	28	PASS	counted 9 tcpblast: done
009	0	29	PASS	counted 9 tcpblast: done
010	0	28	PASS	counted 9 tcpblast: done
011	0	29	PASS	counted 9 tcpblast: done
012	0	29	PASS	counted 9 tcpblast: done
013	0	29	PASS	counted 9 tcpblast: done
014	0	28	PASS	counted 9 tcpblast: done
015	0	28	PASS	counted 9 tcpblast: done
016	0	29	PASS	counted 9 tcpblast: done
017	0	28	PASS	counted 9 tcpblast: done
018	0	29	PASS	counted 9 tcpblast: done
019	0	29	PASS	counted 9 tcpblast: done
020	0	28	PASS	counted 9 tcpblast: done
021	0	29	PASS	counted 9 tcpblast: done
022	0	28	PASS	counted 9 tcpblast: done
023	0	29	PASS	counted 9 tcpblast: done
024	0	29	PASS	counted 9 tcpblast: done
025	0	29	PASS	counted 9 tcpblast: done
026	0	29	PASS	counted 9 tcpblast: done
027	0	29	PASS	counted 9 tcpblast: done
028	0	29	PASS	counted 9 tcpblast: done
029	0	28	PASS	counted 9 tcpblast: done
030	0	28	PASS	counted 9 tcpblast: done
031	0	29	PASS	counted 9 tcpblast: done
032	0	28	PASS	counted 9 tcpblast: done
033	0	29	PASS	counted 9 tcpblast: done
034	0	29	PASS	counted 9 tcpblast: done
035	0	28	PASS	counted 9 tcpblast: done
036	0	29	PASS	counted 9 tcpblast: done
037	0	29	PASS	counted 9 tcpblast: done
038	0	29	PASS	counted 9 tcpblast: done
039	0	29	PASS	counted 9 tcpblast: done
040	0	28	PASS	counted 9 tcpblast: done
041	0	29	PASS	counted 9 tcpblast: done
042	0	29	PASS	counted 9 tcpblast: done
043	0	29	PASS	counted 9 tcpblast: done
044	0	29	PASS	counted 9 tcpblast: done
045	0	29	PASS	counted 9 tcpblast: done
046	0	28	PASS	counted 9 tcpblast: done
047	0	28	PASS	counted 9 tcpblast: done
048	0	28	PASS	counted 9 tcpblast: done
049	0	29	PASS	counted 9 tcpblast: done
050	0	29	PASS	counted 9 tcpblast: done
-- -smp 1 (smp1)
run	rc	secs	verdict	note
001	0	34	PASS	counted 9 tcpblast: done
002	0	35	PASS	counted 9 tcpblast: done
003	0	31	PASS	counted 9 tcpblast: done
004	0	31	PASS	counted 9 tcpblast: done
005	0	31	PASS	counted 9 tcpblast: done
006	0	30	PASS	counted 9 tcpblast: done
007	0	33	PASS	counted 9 tcpblast: done
008	0	30	PASS	counted 9 tcpblast: done
009	0	30	PASS	counted 9 tcpblast: done
010	0	30	PASS	counted 9 tcpblast: done
011	0	31	PASS	counted 9 tcpblast: done
012	0	31	PASS	counted 9 tcpblast: done
013	0	30	PASS	counted 9 tcpblast: done
014	0	31	PASS	counted 9 tcpblast: done
015	0	30	PASS	counted 9 tcpblast: done
016	0	31	PASS	counted 9 tcpblast: done
017	0	31	PASS	counted 9 tcpblast: done
018	0	31	PASS	counted 9 tcpblast: done
019	0	30	PASS	counted 9 tcpblast: done
020	0	30	PASS	counted 9 tcpblast: done
021	0	31	PASS	counted 9 tcpblast: done
022	0	30	PASS	counted 9 tcpblast: done
023	0	31	PASS	counted 9 tcpblast: done
024	0	30	PASS	counted 9 tcpblast: done
025	0	31	PASS	counted 9 tcpblast: done
-- -smp 4 (smp4)
run	rc	secs	verdict	note
001	0	30	PASS	counted 9 tcpblast: done
002	0	30	PASS	counted 9 tcpblast: done
003	0	30	PASS	counted 9 tcpblast: done
004	0	31	PASS	counted 9 tcpblast: done
005	0	30	PASS	counted 9 tcpblast: done
006	0	30	PASS	counted 9 tcpblast: done
007	0	31	PASS	counted 9 tcpblast: done
008	0	30	PASS	counted 9 tcpblast: done
009	0	31	PASS	counted 9 tcpblast: done
010	0	31	PASS	counted 9 tcpblast: done
011	0	31	PASS	counted 9 tcpblast: done
012	0	31	PASS	counted 9 tcpblast: done
013	0	31	PASS	counted 9 tcpblast: done
014	0	30	PASS	counted 9 tcpblast: done
015	0	30	PASS	counted 9 tcpblast: done
016	0	31	PASS	counted 9 tcpblast: done
017	0	30	PASS	counted 9 tcpblast: done
018	0	31	PASS	counted 9 tcpblast: done
019	0	30	PASS	counted 9 tcpblast: done
020	0	31	PASS	counted 9 tcpblast: done
021	0	32	PASS	counted 9 tcpblast: done
022	0	31	PASS	counted 9 tcpblast: done
023	0	32	PASS	counted 9 tcpblast: done
024	0	30	PASS	counted 9 tcpblast: done
025	0	31	PASS	counted 9 tcpblast: done
-- -smp 8 (smp8)
run	rc	secs	verdict	note
001	1	2722	OTHER	Boot failed: could not read the boot disk
-- -smp 8h (smp8h)
run	rc	secs	verdict	note
001	0	37	PASS	counted 9 tcpblast: done
002	1	844	OTHER	TIMEOUT at stage: burst-wait
003	1	140	OTHER	TIMEOUT at stage: burst-wait
004	1	146	OTHER	TIMEOUT at stage: burst-wait
005	1	146	OTHER	TIMEOUT at stage: burst-wait
006	1	146	OTHER	TIMEOUT at stage: burst-wait
007	1	146	OTHER	TIMEOUT at stage: burst-wait
008	1	142	OTHER	TIMEOUT at stage: burst-wait
009	1	145	OTHER	TIMEOUT at stage: burst-wait
010	1	147	OTHER	TIMEOUT at stage: burst-wait
011	1	146	OTHER	TIMEOUT at stage: burst-wait
012	1	147	OTHER	TIMEOUT at stage: burst-wait
013	0	42	PASS	counted 9 tcpblast: done
014	1	146	OTHER	TIMEOUT at stage: burst-wait
015	1	146	OTHER	TIMEOUT at stage: burst-wait
016	0	42	PASS	counted 9 tcpblast: done
017	1	147	OTHER	TIMEOUT at stage: burst-wait
018	0	32	PASS	counted 9 tcpblast: done
019	1	141	OTHER	TIMEOUT at stage: burst-wait
020	0	32	PASS	counted 9 tcpblast: done
021	1	141	OTHER	TIMEOUT at stage: burst-wait
022	0	32	PASS	counted 9 tcpblast: done
023	1	140	OTHER	TIMEOUT at stage: burst-wait
024	1	141	OTHER	TIMEOUT at stage: burst-wait
025	1	141	OTHER	TIMEOUT at stage: burst-wait
-- -smp 8pin (smp8pin)
run	rc	secs	verdict	note
001	1	146	OTHER	TIMEOUT at stage: burst-wait
002	1	141	OTHER	TIMEOUT at stage: burst-wait
003	0	31	PASS	counted 9 tcpblast: done
004	0	31	PASS	counted 9 tcpblast: done
005	0	32	PASS	counted 9 tcpblast: done
006	0	31	PASS	counted 9 tcpblast: done
007	0	31	PASS	counted 9 tcpblast: done
008	0	32	PASS	counted 9 tcpblast: done
-- the alternation, one run a leg (its first leg of each tip; every later leg names the same commit, kernel and driver, and `stub: none`, or §3.2 refuses)
date:       2026-12-12T19:43:28-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-stress
commit:     b300bc5634fad390ca6ad0bb1f3d49f107e7529a (merge: land Phase 12 Wave 1 manifest swaps)
kernel:     /nix/store/4fkmnsl6zxac1fb66c9fff38l72wb20l-r9-kernel-x64-b300bc5
kernel sha: 1be8a014993ce045f67587a6f10438fac38ee50b91384df95778bdf32ab94aeb
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        2.05, 4.75, 7.09
shape:      -smp 8, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=1, the leg does not stop at a failure
stub:       none
start:      2026-12-12T19:43:28-05:00
end:        2026-12-12T19:45:52-05:00
date:       2026-12-12T19:45:56-05:00
tree:       /home/req/code/r9/target/ap-debug/wt-smp10
commit:     b812b5a309ffa44ecb1b9396facb8618499c1f73 (fix(gates): the x86_64 two-guest and legacy gates name the NIC the ker)
kernel:     /nix/store/4lrnv93p8f1yfd350v94nzipy8qmlm9f-r9-kernel-x64-b812b5a
kernel sha: e50dc646e5df4bd633fb38282b817789e5e713347d024e6bdacd0519b55ada41
host:       Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:        9.08, 6.63, 7.44
shape:      -smp 8, rounds=1 burstn=8 burstrounds=512, KVM, tap, unpinned; runs=1, the leg does not stop at a failure
stub:       none
start:      2026-12-12T19:45:56-05:00
end:        2026-12-12T19:48:21-05:00
-- the alternation's every run
series-x8i1: 001	1	144	OTHER	TIMEOUT at stage: burst-wait
series-x8i2: 001	0	32	PASS	counted 9 tcpblast: done
series-x8i3: 001	0	31	PASS	counted 9 tcpblast: done
series-x8i4: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-x8i5: 001	0	33	PASS	counted 9 tcpblast: done
series-x8i6: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-x8i7: 001	0	32	PASS	counted 9 tcpblast: done
series-x8i8: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-p8i1: 001	1	145	OTHER	TIMEOUT at stage: burst-wait
series-p8i2: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-p8i3: 001	1	140	OTHER	TIMEOUT at stage: burst-wait
series-p8i4: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-p8i5: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-p8i6: 001	1	141	OTHER	TIMEOUT at stage: burst-wait
series-p8i7: 001	0	31	PASS	counted 9 tcpblast: done
series-p8i8: 001	1	140	OTHER	TIMEOUT at stage: burst-wait
```

---

## 3. The eight-CPU wedge, read in a held guest

**In one paragraph.**  At `-smp 8` the stress gate does not finish its burst.  All eight `tcpblast`s are launched and each is stopped between two syscalls, the last one's result still in its register; on the host's side every connection stops within 5 ms of the others, its window closed and nothing unacknowledged.  The kernel is not dead and has lost nothing: all eight CPUs are in the scheduler — one writing a `sched: switch` line to the serial port a byte at a time, the other seven waiting for that print's lock.  Once a tick's round trip costs more than the tick period, the next tick is due before the process it preempted runs one instruction, and the state feeds itself.  Nothing more is needed to end it than the host's not reading the serial for a few seconds: the wire runs at full speed and most CPUs go idle.  The same series was clean at `-smp 1`, `2` and `4` (25, 50 and 25 runs).

### 3.1 What the series' own run left

The `-smp 8` leg's first run ended at the driver's `TIMEOUT at stage: burst-wait` (the burst's budget is 2700 s; the run took 2722 s).  Its serial capture is 10,473,555 lines.  10,472,814 of them are `sched: switch` lines and 10,472,511 of those are a preemption that gave the same pid straight back: 1,495,848 each on seven pids — `4->4`, `22->22`, `30->30`, `34->34`, `38->38`, `42->42`, `44->44` — and 193 more from before the stall.  The `tcpblast` lines end at line 1,754 (`tcpblast: round 23 ok`): 533 round lines out of the eight bursts' 4096, the largest round number among them 150, and the one `done` line is the baseline's.  After that line come 10,473,400 lines, of which 890 are anything but a same-pid switch, and those come first.  The first of the seven pids' same-pid switches is at line 225, while the bursts were still running (`w/capture-run001.txt`).

On the wire (`w/stall-run001.txt`, `w/wire-run001.txt`; `t` is seconds from the capture's first packet): the baseline ran and closed.  The seven first burst connections were dialled between t=0.119 and t=1.535, and the last byte of any of them left the guest or the host between t=1.648 and t=1.653; none followed for about 2698 s.  Each stood mid-round.  Everything the guest had sent was acknowledged, everything the host had echoed was acknowledged, and the window the guest last offered was `0` on 4 and `2048` on 3.  The eighth `tcpblast` dialled at t=2699.970.  The host's echo peer saw 9 connections open; its 9 `closed` lines are what it prints at the gate's teardown (`nix/gates/host-echo.c`), so no connection had closed.  Then in the seconds t=2703 to 2705 — the budget spent, the driver reading the capture for its tail and not yet reading the serial, before it killed QEMU — the wire carried 27,531,264 bytes from the guest and as many back.

| port | dialled at | guest's last byte | host's last byte | guest sent | host echoed | both acknowledged | window the guest last offered |
|-----:|-----------:|-----------------:|----------------:|-----------:|------------:|:-----------------:|------:|
| 47748 | 0.119 | 1.649 | 1.639 | 4,978,688 | 4,950,016 | yes | 0 |
| 64173 | 0.330 | 1.637 | 1.648 | 4,489,216 | 4,489,216 | yes | 2048 |
| 47850 | 0.556 | 1.651 | 1.651 | 3,246,080 | 3,246,080 | yes | 0 |
| 59134 | 0.792 | 1.645 | 1.651 | 2,326,528 | 2,314,240 | yes | 0 |
| 46955 | 1.020 | 1.653 | 1.642 | 1,572,276 | 1,542,144 | yes | 0 |
| 51887 | 1.269 | 1.642 | 1.649 | 786,432 | 786,432 | yes | 2048 |
| 55830 | 1.535 | 1.641 | 1.649 | 131,072 | 131,072 | yes | 2048 |

### 3.2 The diagnostic leg, its control, and a guest held in the wedge

The diagnostic leg (`x/series-smp8h`, at `b300bc56`; §2 has its venue and every run's line) stalled in 19 of its 25 runs (runs 002–012, 014–015, 017, 019, 021 and 023–025) and passed the rest (runs 001, 013, 016, 018, 020 and 022).  
Its first stall, run 002, was held: the driver reached its 120 s budget at 18:35:10 and then kept reading the serial without acting, so that the guest saw what it had seen before; it was read through the stub and released at 18:46:47 (`w/hold.txt`).

The control (`x/series-smp8pin`, at `b812b5a3`, the tip before `76606453`; no hold, no stub) is the same leg at the tip before the kernel fix.  It stalled too, in 2 of its 8 runs (runs 001–002): the wedge is older than the fix.  The files the mechanism lives in are identical at the two tips (`git diff --stat b812b5a3..b300bc56` over `proc.rs`, `trap.rs`, `timer.rs`, `uart16550.rs`, `devcons.rs`, `console.rs`, `sched.rs` and `proto.rs` is empty), so the fix did not make it.  The diagnostic leg stalled in 19 of 25 and this control in 2 of 8.  The two legs ran one after the other, so the tip is not all that differs between them: the hour, what else the host was doing, and the gdb stub the diagnostic leg's guests were given.

The two legs' rates are not those of one tip (Fisher's exact test, two-sided, on 19 of 25 against 2 of 8: p = 0.015), and more than the tip differed between them.  So the gate was run again at the two tips **alternately**, 8 runs a tip, on an otherwise idle host: the same driver and budget, no stub on either side, no hold, each run its own one-run leg; an odd pair takes `b300bc56` first and an even pair `b812b5a3` (`x/interleave.sh`; `x/series-x8i<k>/` at `b300bc56` and `x/series-p8i<k>/` at `b812b5a3`, each with its venue):

| pair | first | at `b300bc56` | secs | at `b812b5a3` | secs |
|-----:|-------|---------|-----:|---------|-----:|
| 1 | `b300bc56` | OTHER — TIMEOUT at stage: burst-wait | 144 | OTHER — TIMEOUT at stage: burst-wait | 145 |
| 2 | `b812b5a3` | PASS — counted 9 tcpblast: done | 32 | OTHER — TIMEOUT at stage: burst-wait | 141 |
| 3 | `b300bc56` | PASS — counted 9 tcpblast: done | 31 | OTHER — TIMEOUT at stage: burst-wait | 140 |
| 4 | `b812b5a3` | OTHER — TIMEOUT at stage: burst-wait | 141 | OTHER — TIMEOUT at stage: burst-wait | 141 |
| 5 | `b300bc56` | PASS — counted 9 tcpblast: done | 33 | OTHER — TIMEOUT at stage: burst-wait | 141 |
| 6 | `b812b5a3` | OTHER — TIMEOUT at stage: burst-wait | 141 | OTHER — TIMEOUT at stage: burst-wait | 141 |
| 7 | `b300bc56` | PASS — counted 9 tcpblast: done | 32 | PASS — counted 9 tcpblast: done | 31 |
| 8 | `b812b5a3` | OTHER — TIMEOUT at stage: burst-wait | 141 | OTHER — TIMEOUT at stage: burst-wait | 140 |

Stalled in 4 of the 8 runs at `b300bc56` and in 7 of the 8 at `b812b5a3`; the runs that passed took 31–33 s, the runs that stalled 140–145 s.  **The tip does not decide the rate.**  Run alternately, `b812b5a3` stalled the more often: 7 of 8 against 4 of 8 (p = 0.28).  With the two legs before it that is 23 of 33 at `b300bc56` against 9 of 16 at `b812b5a3` (p = 0.52), where the two legs alone had read 19 of 25 against 2 of 8 (p = 0.015).  The wedge is at both tips, then, and how often a run meets it swings widely between legs of one tip: at `b812b5a3`, 2 of 8 and then 7 of 8, the two legs within 36 minutes.  The push changed neither the wedge nor, by this, its frequency; what the frequency follows is not read.  The alternation differs from the two legs in more than the hour — no stub on either side, and a build check before every run instead of once a leg — and neither is shown to matter — the old tip, which never had the stub, is the one whose rate moved most.

### 3.3 The held guest

Eight samples of its eight CPUs were taken about a second apart, the serial still read (`w/held-samples.txt`):

| sample | writing the line (`putb`) | waiting for the lock (`MCSLock::lock`) | anything else | of those waiting, `sched_loop` among the four nearest kernel addresses |
|-------:|------------------------------:|------------------------------------:|------------:|------------------------------------------------:|
| 1 | 1 | 6 | 1 | 3 |
| 2 | 1 | 7 | 0 | 7 |
| 3 | 1 | 7 | 0 | 7 |
| 4 | 1 | 7 | 0 | 6 |
| 5 | 1 | 7 | 0 | 4 |
| 6 | 1 | 7 | 0 | 7 |
| 7 | 1 | 7 | 0 | 6 |
| 8 | 1 | 7 | 0 | 7 |

In every sample one CPU is in `Uart16550::putb` — the console lock's owner, inside the `print` of a `sched: switch` line — and the others are spinning for that lock: seven in each sample but sample 1, where six are and the seventh was caught in `x86_64::smp::current_cpu_id` with no frame read.  The first detailed read, a minute before the samples, names the lock: each of six CPUs' stacks runs `MCSLock::lock` under `sched_loop` under `Console as core::fmt::Write>::write_fmt` under `port::console::print` (`w/held-read-1.txt`).  `sched_loop` is among the four nearest kernel addresses of 47 of the 55 lock-waiting CPUs sampled, and no CPU is in `trap::idle_wait` in any sample.

Its seventeen processes (`w/held-read-2.txt`):

| state | count | who |
|-------|------:|-----|
| `Blocked` | 1 | `devip-poll`, a kernel process |
| `Blocked` | 1 | `init` `init -t` |
| `Blocked` | 1 | `pager`, a kernel process |
| `Blocked` | 1 | `paqfs`, no argv |
| `Blocked` | 1 | `rc`, no argv |
| `Blocked` | 1 | `rc` `/bin/rc -i` |
| `Blocked` | 1 | `rc` `/bin/rc /lib/netstress.rc tap 1 8 512` |
| `Ready` | 4 | `tcpblast` `/bin/tcpblast 192.168.122.1 7777 512` — pids 26, 30, 38, 46 |
| `Running` | 4 | `tcpblast` `/bin/tcpblast 192.168.122.1 7777 512` — pids 18, 22, 34, 42 |
| `Running` | 2 | `rc`, no argv — pids 48, 49 |

All eight `tcpblast`s are there (`/bin/tcpblast 192.168.122.1 7777 512`), 4 `Running` and 4 `Ready`; `wake_pending` is set on 8 of them.  No CPU is idle (`idle_mask = 0x0`) and the run queues hold only two of them (`q0`: 30, 38).  `devip-poll` is `Blocked` in its idle wait, and nothing waits to be woken: `NET_WAITERS   pids=[] dropped=0`, `PENDING_WAKES pids=[] dropped=0` (`w/held-read-1.txt`).  The network is idle because its clients are.

Where each stopped (`w/held-frames.txt`).  A process's frame is its user state as the syscall entry saved it; `ax` is what the kernel put there:

| user pc | what it is | `tcpblast`s there | `ax`, hex |
|--------:|-----------|------------------:|-----------|
| `0x204275` | the `ret` after the `syscall` of the stub that loads 51 (`pwrite`) | 3 | 0x17, 0x8000, 0x8000 |
| `0x204284` | the `ret` after the `syscall` of the stub that loads 50 (`pread`) | 5 | 0x800, 0x800, 0x800, 0x800, 0x800 |

Each had a result back from its last syscall and never got to use it: writes that returned 23 and 32768; reads that returned 2048.  Under each parked context the kernel stack has the interrupt handler outermost (`w/held-read-1.txt`: `x86_64::trap::trap` above `x86_64::trap::intrcommon`): the tick took the process in ring 3, at that `ret`, before it ran one more instruction.

### 3.4 The drain

With the guest held, the driver's own process was stopped twice with SIGSTOP and let go on with SIGCONT, and its wire read from the capture (`w/pause.txt` lists every second that carried more than 100000 bytes):

| the host's reading of the serial | seconds | bytes from the guest | bytes back |
|---------------------------------|--------:|--------------------:|-----------:|
| stopped, 18:45:44 to 18:45:50 | 7 | 73,833,908 | 73,899,008 |
| stopped, 18:46:20 to 18:46:25 | 4 | 45,539,916 | 45,654,016 |

and from the first burst's end to the first pause, between the pauses and after the last one, no second carried that much.  During the second pause four samples were taken (`w/pause-samples.txt`): 5, 3, 3, 7 CPUs in `trap::idle_wait`, the boot CPU in `virtio_net_irq` in 2 of the four, a line being written in 1.  With the drain running, the eight samples above show no idle CPU at all.

### 3.5 How it holds itself up, in the code

1. Every timer interrupt sets `resched`, and after its EOI `preempt` calls `reschedule` on a process the interrupt found in ring 3 (`x86_64/src/trap.rs`).
2. `reschedule` keeps the process and switches nothing only while no run queue holds an entry (`x86_64/src/proc.rs`).  Otherwise the CPU parks the process; the scheduler loop publishes it `Ready` and enqueued (`release_left_proc`) and picks again (`pick_next`).
3. `pick_next` prints `sched: switch from->to`, under the process table's lock and the console's; each byte of it is a port write (`uart16550::putb`).
4. Eight CPUs whose ticks fall together each find a neighbour's just-parked entry, so each parks its own process and prints a line once a cycle.  At the rate the capture shows — about 555 such lines a second on each of seven CPUs, a cycle every 1.8 ms — a line is about 0.23 ms of the cycle.  The tick is re-armed at its own start for 1 ms (`TICKS_PER_SEC`), so it is already due when the CPU returns to its process: the process is taken at its first instruction and the cycle starts again.  A process gets work done only inside a syscall, which its entry runs with interrupts masked (`x86_64/src/trap.rs`: "IF/TF/DF/NT/AC cleared") — and it cannot reach its next syscall.

5. Two readings, not measurements.  At four CPUs four lines a cycle would be about 0.9 ms at the same cost a line, under the tick's 1 ms, which is where the clean `-smp 4` leg would sit.  And that the print gets cheaper when the host stops reading: §3.4 measures the wire's return, not the byte's cost; my reading is that with the host's end full QEMU drops the byte inside its device model, and a port write no longer carries a write to the host's end.

**The same lines are in the clean runs** (`w/selflines.txt`: every run's capture of each shape, counted by `records/selflines.py`).  A clean run prints a few thousand of them and finishes; in a run that does not, the count runs away:

| shape | runs | clean | `sched: switch` lines in a clean run | of those, same-pid | same-pid lines in a run that did not pass |
|-------|-----:|------:|-----------------------------------:|-----------------:|------------------------------------------:|
| `-smp 1` | 25 | 25 | 5,907–8,444 | 2–4 | — |
| `-smp 2` | 50 | 50 | 10,439–11,510 | 5,987–6,804 | — |
| `-smp 4` | 25 | 25 | 13,680–17,189 | 9,404–12,926 | — |
| `-smp 8`, the diagnostic leg | 25 | 6 | 9,930–14,129 | 7,534–11,405 | 311,833–2,420,600 |
| `-smp 8`, the control | 8 | 6 | 9,929–11,429 | 7,548–9,060 | 413,734–443,002 |
| `-smp 8`, the series' own run | 1 | 0 | — | — | 10,472,511 |

Every clean run's burst is the same work, 4,106 `tcpblast` lines in each.  At eight CPUs the diagnostic leg's 6 clean runs printed 7,534–11,405 of these lines and the control's 6 printed 7,548–9,060; at four a clean run prints 9,404–12,926.  Their runs that did not pass printed at least 311,833 and 413,734.  So a clean run at eight CPUs is not a run that printed faster: neither eight-CPU leg prints more of these lines than a run at four, and the stall is the count's taking off.

### 3.6 What is not established

- What tips a busy burst into it.  The capture shows the seven pids' same-pid switches from early in the burst; the instant past which it cannot recover is not pinned.  Nor what sets how often a run meets it: at `b812b5a3`, one leg stalled 2 of 8 runs and the next, within the hour, 7 of 8 (§3.2).
- The byte's cost on either side of the drain, and so the threshold's place: it lies between four and eight CPUs on this host, this QEMU and this console path, and another could move it.
- Nothing is changed in the kernel or in the gate.  The corrected classifier is in `series-diag.sh` alone.

---

## 4. `SMP-10` — the x86_64 scale-out at the pin

Lane S ran three drivers at the pin, in one tree, on smoke images composed there: the committed `boot-r9-smoke-x64` (the chain leg and the cpu-chain leg) at 4 and 8 CPUs, the committed `boot-r9-smp-stress-x64` at 4 and 8, and an evidence driver cut for this review (`sysstat-smp-x64.expect`: every AP online, the shootdown, a `#c/sysstat` line a processor, the write's reset, and every processor scheduled under load) at 4 and 8, twice under KVM and once under TCG.  It is not a committed gate.

| leg | rc | wall | the driver's verdict |
|-----|---:|-----:|---------------------|
| `sys4-kvm1` | 0 | 4m51 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-kvm1` | 0 | 4m44 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `stress4-kvm1` | 0 | 0m48 | ALL STAGES PASS — smp-stress |
| `stress8-kvm1` | 0 | 0m42 | ALL STAGES PASS — smp-stress |
| `smp4-kvm1` | 0 | 5m00 | ALL STAGES PASS — smoke |
| `smp8-kvm1` | 0 | 6m32 | ALL STAGES PASS — smoke |
| `sys4-kvm2` | 0 | 4m26 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-kvm2` | 0 | 3m52 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `sys4-tcg1` | 0 | 20m34 | PASS — 4 CPUs online, shootdown ok, 4 sysstat lines, reset 2811 -> 291 |
| `sys8-tcg1` | 0 | 3m53 | PASS — 8 CPUs online, shootdown ok, 8 sysstat lines, reset 2811 -> 291 |
| `smp4-tcg1` | 0 | 13m21 | ALL STAGES PASS — smoke |
| `smp8-tcg1` | 0 | 16m06 | ALL STAGES PASS — smoke |

Wall is the whole `nix run`, the image's assembly included.  A TCG leg takes one lock shared by every lane (`/tmp/r9-tcg.lock`), so its wall can be mostly waiting; from each leg's end time, its wall and the matrix's own start and end times:

- `sys4-tcg1`: 1234 s of wall, 941 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-x64 tcg1`).
- `sys8-tcg1`: 233 s of wall, 188 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-crl-x64 tcg1`).
- `smp4-tcg1`: 801 s of wall, 447 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-crl-x64 tcg1`, `boot-r9-mesh-two-vm-stream-rekey-x64 tcg1`).
- `smp8-tcg1`: 966 s of wall, 505 of them before lane G released the lock (`boot-r9-mesh-two-vm-stream-rekey-x64 tcg1`).

The venue, as the lane wrote it before its first guest:

```
date:        2026-12-12T13:51:29-05:00
commit:      b812b5a309ffa44ecb1b9396facb8618499c1f73 (fix(gates): the x86_64 two-guest and legacy gates name the NIC the ker)
kernel:      /nix/store/4lrnv93p8f1yfd350v94nzipy8qmlm9f-r9-kernel-x64-b812b5a
kernel sha:  e50dc646e5df4bd633fb38282b817789e5e713347d024e6bdacd0519b55ada41
drivers:     /home/req/code/r9/target/ap-debug/review-1212/s/sysstat-smp-x64.expect sha256=83be2d6b72a9b2712003e7f02e61ce011ac79942c87d8d2217291f3558af5daa
host:        Linux 7.4.0-rc6 qemu 11.1.2 nproc 16
load:         8.16, 13.39, 14.45
beside:      1 other guests were running when this lane started (KVM legs need no idle host; TCG legs take the flock)
```

### The readings

From each evidence leg's own capture, a reading at a time (`load` in milli-CPUs; `idle` and `irq` in percent; "the others" is every processor but cpu0):

| leg | reading | cpu0 idle / irq | the others' idle, least–most | the others' irq, most | the driver's counts |
|-----|---------|----------------|---------------------------|----------------------|--------------------|
| `sys4-kvm1` | since-boot | 76 / 4 | 46–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys4-kvm1` | under-load | 12 / 8 | 7–17 | 0 | least 8653 syscalls in 6 s |
| `sys8-kvm1` | since-boot | 73 / 5 | 36–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys8-kvm1` | under-load | 46 / 40 | 8–43 | 0 | least 1130 syscalls in 6 s |
| `sys4-kvm2` | since-boot | 19 / 0 | 77–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys4-kvm2` | under-load | 3 / 1 | 6–9 | 0 | least 10215 syscalls in 6 s |
| `sys8-kvm2` | since-boot | 75 / 2 | 51–99 | 0 | syscalls 2811 → 291 at the reset |
| `sys8-kvm2` | under-load | 5 / 1 | 17–64 | 0 | least 2331 syscalls in 6 s |
| `sys4-tcg1` | since-boot | 62 / 15 | 30–93 | 1 | syscalls 2811 → 291 at the reset |
| `sys4-tcg1` | under-load | 21 / 9 | 3–17 | 0 | least 365 syscalls in 6 s |
| `sys8-tcg1` | since-boot | 28 / 11 | 77–94 | 1 | syscalls 2811 → 291 at the reset |
| `sys8-tcg1` | under-load | 17 / 7 | 5–18 | 0 | least 341 syscalls in 6 s |

---

## 5. `06-08` / `DIST-15` — the x86_64 leg

### The two-VM mesh gate, `boot-r9-mesh-two-vm-x64`

Red first — at `015cbfbd`, under KVM, with the committed wrapper — in the lane's words:

```
RED at 015cbfbd, KVM, committed wrapper: Node A died at its first stage — "pci: virtio-net 1af4:1000 at 00:02.0 rejected (transitional, modern-only)", "devether: no ether0"; the driver sat in its 300 s announce timeout (stopped by hand). Capture: RED-node-a-015cbfbd-nic.log
```

| run | rc | wall | verdict |
|-----|---:|-----:|---------|
| `kvm1` | 0 | 7m51 | PASS — `mesh-two-vm-x64 PASS` |
| `kvm2` | 0 | 5m34 | PASS — `mesh-two-vm-x64 PASS` |
| `tcg1` | 0 | 4m18 | PASS — `mesh-two-vm-x64 PASS` |

These three ran at `b812b5a3`, the fix for the red above (`fix(gates): … the non-transitional card`).

### The certified stream gates on x86_64

The three gates of the `06-08` leg, ported to x86_64 on the branch `plan-06-08-x64-certified` (its tip when every run below was made: `6b41a264`), each run under KVM twice and under TCG by `run-matrix.sh`; the matrix's own record:

| gate | KVM | TCG |
|------|-----|-----|
| `boot-r9-mesh-two-vm-stream-x64` | kvm1 PASS; kvm2 PASS | tcg1 RED rc=1; tcg2 RED rc=1 |
| `boot-r9-mesh-two-vm-stream-crl-x64` | kvm1 PASS; kvm2 PASS | tcg1 PASS |
| `boot-r9-mesh-two-vm-stream-rekey-x64` | kvm1 PASS; kvm2 PASS | tcg1 INTERRUPTED, no verdict; tcg2 RED rc=1 |

Lane G's agent stopped on its provider's usage limit at about 15:08 with the re-key gate's TCG driver in its fourth step; that leg has no verdict, and `g-finish.sh` ran the legs after it.  The agent wrote no report; everything here is the matrix's own record.

### What each Node B capture says of its mount

Counted from the captures: how many times `rc` answered `missing newline at end of line` (its parser's words for a line that ended inside a quote), and what followed the line that asked for the mount.

| run | rc's unterminated lines | after the mount was asked for |
|-----|------------------------:|------------------------------|
| `stream-crl-x64-kvm1` | 0 | the server closed before a message completed, on 3 of its dials |
| `stream-crl-x64-kvm2` | 0 | the server closed before a message completed, on 3 of its dials |
| `stream-crl-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-rekey-x64-kvm1` | 0 | the program ran on Node A (after 12 re-keys) |
| `stream-rekey-x64-kvm2` | 0 | the program ran on Node A (after 11 re-keys) |
| `stream-rekey-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-rekey-x64-tcg2` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-x64-kvm1` | 0 | the program ran on Node A |
| `stream-x64-kvm2` | 0 | the program ran on Node A |
| `stream-x64-tcg1` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |
| `stream-x64-tcg2` | 2 | Node B's own factotum refused `begin`, on 3 of its dials |

### The probe: are lines typed that way lost?

Two boots of the composed image at `b812b5a3` (lane S's tree; the evidence driver's boot to the prompt), and in each guest three phases of twelve typed lines, a line `echo X<tag>` and seventy letters — a command about as long as the feed loader's, and, like it, one `echo` run a line.  Each line a guest runs prints its tag at a line's start; the count is of those.  The driver is `records/probe/probe-feed.expect` (cut by `mkprobe.py` from the evidence driver); its counting lines were run first on a capture of known content (`calib.py`).

| accel | phase | answered, of 12 | typed echoes seen | rc: missing newline | rc: syntax error | typing took | quiet after |
|-------|-------|--------------:|------------------:|---------------------:|-----------------:|-------------:|------------:|
| tcg | F: a line every 120 ms, no wait — the feed loader's shape | 4, of 12 | 5 | 0 | 0 | 1444 ms | 6262 ms |
| tcg | W: the same, each line confirmed | 11, of 12 | 12 | 0 | 0 | 107500 ms | 3503 ms |
| tcg | S: a line every 600 ms, no wait | 12, of 12 | 12 | 0 | 0 | 7211 ms | 11781 ms |
| kvm | F: a line every 120 ms, no wait — the feed loader's shape | 12, of 12 | 12 | 0 | 0 | 1446 ms | 3501 ms |
| kvm | W: the same, each line confirmed | 12, of 12 | 12 | 0 | 0 | 2594 ms | 3502 ms |
| kvm | S: a line every 600 ms, no wait | 12, of 12 | 12 | 0 | 0 | 7211 ms | 3502 ms |

---

## 6. The legacy 9P gate (`06-07`) on x86_64

`boot-r9-legacy-9p-x64` had never run on an x86_64 host.  It is red at its host leg still, and the commit that fixed its mechanics says so in as many words (`6802b16b`).

The gate's every leg on this host, in order:

```
run	rc	secs	verdict
at the pin (b812b5a3, committed wrapper): legacy-kvm1, legacy-kvm2, legacy-tcg1 — see m/table.txt — all rc=1 at spawn: Could not set up host forwarding rule tcp::564-:564
with the port fix (review-1212, diff a51daad99771dd5e): fix-kvm1 — rc=1 secs=245 — at spawn: -serial stdio: cannot use stdio by multiple character devices (m/legacy-fix-2-serial-red)
with the port and serial fixes (review-1212 at b812b5a3 + diff ce728209cda87155): fix-kvm1 — rc=1 secs=323 — banner, services, prompt, rfno-legacy ok; host leg FAILED: mount: fsversion: fsrpc: muxrpc: unexpected eof (m/legacy-fix-3-no-listener)
with the port and serial fixes: fix-kvm2 — the same four stages ok, stopped before the host leg (m/legacy-fix-3-no-listener/fix-kvm2)
with a hand-started listener on tcp!*!564 (experiments, never to land): exp2, exp3 — host leg the same EOF; the guest TCP table unchanged after each dial; after the first dial one sweep hlisten killed by a refused note, pid 54 / pid 52 (m/legacy-exp)
committed 6802b16b on review-1212 (wt-0608): the runs diff plus three comment blocks; changed non-comment lines identical (m/recon); the final text passes the no-guest parse check (m/parsecheck-legacy); NOT pushed
VERDICT: the gate is RED at its host leg. The services image announces no tcp 564 listener and binds no NIC (its sweep is loopback-only by its own words); a venue decision for the owner
DONE
```

---

## 7. CI: the pin, and the tip the series ran at

### The two tips, job by job

```
# CI's gate jobs on the two tips, as the API answered them (ci/check/*.json)
job                                    015cbfbd   b812b5a3
  boot-r9-tier1                         RED 8m06   RED 11m39
  boot-r9-net-smoke-iommu-x64           RED 20m15  RED 24m01
  boot-r9-net-smoke-heap-growth-x64     RED 23m23  RED 21m32
  boot-r9-mesh-two-vm-stream-a64        RED 12m43  RED 13m27
  boot-r9-net-smoke                     RED 16m42  RED 19m17
  boot-r9-net-smoke-high-frames-x64     RED 18m50  RED 18m35
  boot-r9-net-smoke-x64                 RED 23m36  RED 21m38
  boot-r9-std-suite-x64                 RED 16m06  RED 10m07
  boot-r9-net-smoke-high-bar-x64        RED 23m30  RED 18m28
  boot-r9-smp-stress-x64                RED 22m04  ok       
  boot-r9-mesh-three-vm-vde-a64         RED 10m46  RED 13m28
  boot-r9-sd                            RED 16m51  RED 17m01
  boot-r9-mesh-two-vm-x64               RED 19m52  ok       
  boot-r9-mesh-two-vm-stream-crl-a64    RED 12m39  RED 13m25
  boot-r9-mesh-two-vm-stream-rekey-a64  RED 14m03  RED 13m40
  boot-r9-std-suite-a64                 ok         RED 21m36
  boot-r9-std-x64                       RED 14m09  RED 14m35
  boot-r9-net-smoke-uefi-x64            RED 21m29  RED 22m20
  boot-r9-mesh-three-vm-vde-star-a64    RED 13m20  RED 11m03
015cbfbd: 17 of 35 jobs success (17 of 35 completed)
b812b5a3: 18 of 35 jobs success (18 of 35 completed)
# the reds at b812b5a3, with the failing step and its duration
   boot-r9-smoke-x64-avx2-tcg            ok       
   boot-r9-mem-pressure                  ok       
   boot-r9-smp-stress                    ok       
   b812b5a3 boot-r9-sd: failure at step 'composed aarch64 storage gate — `#S` over one pair of disks twice, through the shell' (16m45), job 17m01
   b812b5a3 boot-r9-tier1: failure at step 'aarch64 tier-1 sweep (explicit TCG)' (11m19), job 11m39
   boot-r9-large-memory-x64              ok       
   boot-r9-smoke-x64-smp1                ok       
   boot-r9-auth-x64                      ok       
   b812b5a3 boot-r9-mesh-two-vm-stream-crl-a64: failure at step 'aarch64 certified two-guest mesh — revoked MeshCert refused, no ELF64 (explicit TCG)' (13m07), job 13m25
   boot-r9-smoke                         ok       
   boot-r9-sd-x64                        ok       
   b812b5a3 boot-r9-net-smoke-x64: failure at step 'x64 composed net gate (explicit TCG)' (21m20), job 21m38
   boot-r9-cpu                           ok       
   quick-gate-tcg                        ok       
   boot-r9-mesh-two-vm-x64               ok       
   b812b5a3 boot-r9-std-suite-a64: failure at step "aarch64 -smp 2 suite gate — the std's suite and upstream's own tests, each to its pin (explicit TCG)" (21m15), job 21m36
   b812b5a3 boot-r9-net-smoke-uefi-x64: failure at step 'x64 net gate under OVMF (explicit TCG)' (22m04), job 22m20
   b812b5a3 boot-r9-mesh-three-vm-vde-star-a64: failure at step 'aarch64 concurrent mesh — vde_switch L2, B and C mount A together (explicit TCG)' (10m40), job 11m03
   b812b5a3 boot-r9-std-x64: failure at step 'x64 -smp 2 std gate — an r9-built std program in the chain image (explicit TCG)' (14m19), job 14m35
   b812b5a3 boot-r9-net-smoke: failure at step 'composed aarch64 net smoke' (19m02), job 19m17
   b812b5a3 boot-r9-mesh-three-vm-vde-a64: failure at step 'aarch64 three-host mesh — vde_switch L2, A exports, B and C mount/exec (explicit TCG)' (13m08), job 13m28
   b812b5a3 boot-r9-mesh-two-vm-stream-a64: failure at step 'aarch64 certified two-guest mesh — QEMU stream L2, factotum Noise, sealed mount, remote exec (explicit TCG)' (13m08), job 13m27
   boot-r9-sd-high-frames-x64            ok       
   boot-r9-smp-stress-x64                ok       
   boot-r9-smoke-x64-release             ok       
   boot-r9-mem-pressure-x64              ok       
   b812b5a3 boot-r9-net-smoke-iommu-x64: failure at step "x64 net gate behind qemu's Intel IOMMU (explicit TCG)" (23m46), job 24m01
   boot-r9-mesh-two-vm-a64               ok       
   boot-r9-std-a64                       ok       
   b812b5a3 boot-r9-net-smoke-heap-growth-x64: failure at step 'x64 net gate, the kernel heap growing (explicit TCG)' (21m16), job 21m32
   b812b5a3 boot-r9-mesh-two-vm-stream-rekey-a64: failure at step 'aarch64 certified two-guest mesh — live in-band re-key at threshold 8, mount/exec continues (explicit TCG)' (13m23), job 13m40
   boot-r9-smoke-release                 ok       
   b812b5a3 boot-r9-std-suite-x64: failure at step "x64 -smp 2 suite gate — the std's suite and upstream's own tests, each to its pin (explicit TCG)" (9m43), job 10m07
   b812b5a3 boot-r9-net-smoke-high-bar-x64: failure at step "x64 net gate, the NIC's BAR at 6 GiB (explicit TCG)" (18m04), job 18m28
   b812b5a3 boot-r9-net-smoke-high-frames-x64: failure at step 'x64 net gate, 8G guest, every frame above 4 GiB (explicit TCG)' (18m19), job 18m35
# xtask
job                       015cbfbd   b812b5a3
015cbfbd: 10 of 10 jobs success (10 of 10 completed)
b812b5a3: 10 of 10 jobs success (10 of 10 completed)
```

### Where the reds begin

Three pushes on `main`, every gate job classified by its log's own verdict line.  `d376dfbf` is the last push before Phase 11 landed; `f85de63e` is the landing's records commit, 105 commits later; `b812b5a3` is the pin.  Computed from the saved listings and each red job's own log:

| push | pushed (UTC) | green, of 35 | red, by class |
|------|--------------|-----------:|---------------|
| `d376dfbf` | 2026-12-12 15:14 | 30 | 1 the transitional NIC refused; 1 `FAIL (tree) — timed out`; 1 `TIMEOUT at stage: stdsuite`; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev` |
| `f85de63e` | 2026-12-12 15:49 | 18 | 5 `Node A never announced`; 1 the transitional NIC refused; 7 the `udp-echo` wedge; 1 `FAIL (tree) — timed out`; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev`; 1 `T1-FAIL units` |
| `b812b5a3` | 2026-12-12 18:40 | 18 | 5 `Node A never announced`; 7 the `udp-echo` wedge; 1 `FAIL (tree) — timed out`; 1 a binary not at its pin; 1 a note refused on the stack rule; 1 `TIMEOUT at stage: fs-dev`; 1 `T1-FAIL units` |

- Jobs red at `f85de63e` and not at `d376dfbf` — the ones that began with the landing: `boot-r9-mesh-three-vm-vde-a64`, `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-crl-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64`, `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64`, `boot-r9-tier1`.
- Red at `d376dfbf` and green at `f85de63e`: `boot-r9-std-suite-a64`.
- Red on the pin and green at `f85de63e`: `boot-r9-std-suite-a64`.
- Green on the pin and red at `f85de63e`: `boot-r9-mesh-two-vm-x64`.

### The reds on `b812b5a3`, by class

| jobs | the log's own words | the jobs |
|-----:|---------------------|--------|
| 5 | `Node A never announced` | `boot-r9-mesh-three-vm-vde-a64`, `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-crl-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64` |
| 7 | the `udp-echo` wedge | `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64` |
| 1 | `FAIL (tree) — timed out` | `boot-r9-sd` |
| 1 | a binary not at its pin | `boot-r9-std-suite-a64` |
| 1 | a note refused on the stack rule | `boot-r9-std-suite-x64` |
| 1 | `TIMEOUT at stage: fs-dev` | `boot-r9-std-x64` |
| 1 | `T1-FAIL units` | `boot-r9-tier1` |

`boot-r9-std-x64` passes `fstest: PASS 32 checks` first and then hangs at `fs-dev`; `boot-r9-std-suite-x64`'s refused note is pid 19 on the pin and pid 13 at `d376dfbf`.

### The timeline on `main`

| push | pushed (UTC) | `gates` |
|------|--------------|---------|
| `b812b5a3` | 2026-12-12 18:40 | in_progress |
| `87abebba` | 2026-12-12 18:17 | failure |
| `015cbfbd` | 2026-12-12 16:59 | failure |
| `f85de63e` | 2026-12-12 15:49 | failure |
| `d376dfbf` | 2026-12-12 15:14 | failure |
| `ac8551df` | 2026-12-12 13:41 | failure |
| `a486d7f4` | 2026-12-12 13:14 | failure |
| `810d0eb9` | 2026-12-12 09:37 | failure |
| `c892f127` | 2026-12-12 08:12 | failure |
| `8eba2464` | 2026-12-12 07:59 | failure |
| `457c43f5` | 2026-12-12 07:38 | failure |
| `9e5601b3` | 2026-12-12 06:22 | failure |
| `0e6ee56d` | 2026-12-12 01:15 | failure |
| `d4c38186` | 2026-12-12 00:52 | failure |
| `a194f26e` | 2026-12-11 22:39 | failure |
| `12bc766d` | 2026-12-11 21:47 | failure |
| `9ac68ea5` | 2026-12-11 19:13 | failure |
| `aca3a8b9` | 2026-12-11 17:23 | failure |
| `c39d476d` | 2026-12-11 16:38 | failure |
| `a4451713` | 2026-12-11 15:53 | failure |
| `be1cc60c` | 2026-12-11 15:51 | failure |
| `76b6de5d` | 2026-12-11 14:50 | failure |

(`main-runs.json` and its two later pages, as the API answered them on the day; the pin's run was still in flight in the first page and was read again at its end.)

### Each red's verdict line on `b812b5a3`

```
boot-r9-mesh-three-vm-vde-a64:
    aarch64 three-host mesh — vd | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-three-vm-vde-a64/node-a.log)
boot-r9-mesh-three-vm-vde-star-a64:
    aarch64 concurrent mesh — vd | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-three-vm-vde-star-a64/node-a.log)
boot-r9-mesh-two-vm-stream-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-a64/node-a.log)
boot-r9-mesh-two-vm-stream-crl-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-crl-a64/node-a.log)
boot-r9-mesh-two-vm-stream-rekey-a64:
    aarch64 certified two-guest  | error: Node A never announced (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-rekey-a64/node-a.log)
boot-r9-net-smoke:
    composed aarch64 net smoke | smoke-r9-net: TIMEOUT at stage: udp-echo
    composed aarch64 net smoke | error: composed net smoke FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net/smoke-r9-net.log)
boot-r9-net-smoke-heap-growth-x64:
    x64 net gate, the kernel hea | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, the kernel hea | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-heap-growth-x64/smoke-
boot-r9-net-smoke-high-bar-x64:
    x64 net gate, the NIC's BAR  | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, the NIC's BAR  | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-bar-x64/smoke-r9-
boot-r9-net-smoke-high-frames-x64:
    x64 net gate, 8G guest, ever | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate, 8G guest, ever | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-frames-x64/smoke-
boot-r9-net-smoke-iommu-x64:
    x64 net gate behind qemu's I | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate behind qemu's I | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-iommu-x64/smoke-r9-net
boot-r9-net-smoke-uefi-x64:
    x64 net gate under OVMF (exp | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 net gate under OVMF (exp | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-uefi-x64/smoke-r9-net.
boot-r9-net-smoke-x64:
    x64 composed net gate (expli | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    x64 composed net gate (expli | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net-x64/smoke-r9-net.lo
boot-r9-sd:
    composed aarch64 storage gat | sd-r9: FAIL (tree) — timed out
    composed aarch64 storage gat | error: sd-r9 FAILED at boot 1 (capture: /home/runner/work/r9/r9/target/gates/sd-r9/sd-r9-boot1.log, run directory: /home/runner/work/r9/r9/target/gat
boot-r9-std-suite-a64:
    aarch64 -smp 2 suite gate —  | error: suite FAILED — a binary is not at its pin (the checker named each above; capture: /home/runner/work/r9/r9/target/gates/std-suite-a64/std-suite
boot-r9-std-suite-x64:
    x64 -smp 2 suite gate — the  | note: pid 19 refused: note: bad note stack (stack spoofing refused)
    x64 -smp 2 suite gate — the  | std-suite-x64: FAILED — FAILED at stage: stdsuite — rc wrote no status to /tmp/stdsuite.done (the capture has what `cat` answered)
    x64 -smp 2 suite gate — the  | error: suite FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-suite-x64/std-suite-x64.log)
boot-r9-std-x64:
    x64 -smp 2 std gate — an r9- | std-r9-x64: TIMEOUT at stage: fs-dev
    x64 -smp 2 std gate — an r9- | error: std FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-r9-x64/std-r9-x64.log)
boot-r9-tier1:
    aarch64 tier-1 sweep (explic | T1-FAIL writeprobe readback
    aarch64 tier-1 sweep (explic | tier1-r9: post-pass FAILED — missing T1-OK units
    aarch64 tier-1 sweep (explic | error: tier-1 r9 gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/tier1-r9/tier1-r9.log)
```

### The tip the series ran at

`b300bc56` was pushed at 2026-12-12 20:23 UTC, during the review: the kernel fix `76606453` and the Phase 12 Wave 1 manifest swaps, and the tip the series and the perfbench ran on.  Its two runs, as the API answered them after each had ended (`ci/read-b300bc56.out`, `ci/check/b300bc5*.json`):

| run | jobs | green | red |
|------|-----:|------:|----|
| `gates` | 35 | 17 | 18 |
| `xtask` | 10 | 9 | `tests` |

On the pin (`b812b5a3`) `gates` was 18 of 35 green and `xtask` 10 of 10.  Job by job, `ci/compare-b812b5a3-b300bc56.txt`:

- Red on `b300bc56` and green on the pin: `boot-r9-sd-high-frames-x64`, `boot-r9-sd-x64`.
- Green on `b300bc56` and red on the pin: `boot-r9-mesh-two-vm-stream-crl-a64`.
- Red on both: 16 of the pin's 17 reds; 6 of those ended at another place than on the pin:

| job | at the pin | on `b300bc56` |
|------|-----------|------------|
| `boot-r9-mesh-three-vm-vde-a64` | `Node A never announced` | `Node B never announced its chain export` |
| `boot-r9-mesh-three-vm-vde-star-a64` | `Node A never announced` | `Node B failed` |
| `boot-r9-mesh-two-vm-stream-a64` | `Node A never announced` | `Node B failed` |
| `boot-r9-mesh-two-vm-stream-rekey-a64` | `Node A never announced` | `Node B failed` |
| `boot-r9-net-smoke` | the `udp-echo` wedge | the fixture's `netip: FAIL selftab` |
| `boot-r9-tier1` | `T1-FAIL units` | `TIMEOUT at stage: float-canary` |

The reds on `b300bc56`, by class:

| jobs | the log's own words | the jobs |
|-----:|---------------------|--------|
| 1 | `Node B never announced its chain export` | `boot-r9-mesh-three-vm-vde-a64` |
| 3 | `Node B failed` | `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64` |
| 1 | the fixture's `netip: FAIL selftab` | `boot-r9-net-smoke` |
| 6 | the `udp-echo` wedge | `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64` |
| 1 | `FAIL (tree) — timed out` | `boot-r9-sd` |
| 2 | `sdtest`'s one-call bound: 262144 came back, wanted 2097152 | `boot-r9-sd-high-frames-x64`, `boot-r9-sd-x64` |
| 1 | a binary not at its pin | `boot-r9-std-suite-a64` |
| 1 | a note refused on the stack rule | `boot-r9-std-suite-x64` |
| 1 | `TIMEOUT at stage: fs-dev` | `boot-r9-std-x64` |
| 1 | `TIMEOUT at stage: float-canary` | `boot-r9-tier1` |

What the newly red jobs are is finding 10.

### Each red's verdict line on `b300bc56`

```
boot-r9-mesh-three-vm-vde-a64:
    UNKNOWN STEP | error: Node B never announced its chain export
boot-r9-mesh-three-vm-vde-star-a64:
    UNKNOWN STEP | error: mesh-three-vm-vde-star-a64: Node B failed (capture: /home/runner/work/r9/r9/target/gates/mesh-three-vm-vde-star-a64/node-b.log, driver: /home/runner/work/r9/r
boot-r9-mesh-two-vm-stream-a64:
    UNKNOWN STEP | error: mesh-two-vm-stream-a64: Node B failed (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-a64/node-b.log, driver: /home/runner/work/r9/r9/target
boot-r9-mesh-two-vm-stream-rekey-a64:
    UNKNOWN STEP | error: mesh-two-vm-stream-rekey-a64: Node B failed (capture: /home/runner/work/r9/r9/target/gates/mesh-two-vm-stream-rekey-a64/node-b.log, driver: /home/runner/work/
boot-r9-net-smoke:
    UNKNOWN STEP | netip: FAIL selftab
    UNKNOWN STEP | smoke-r9-net: a fixture printed netip: FAIL — aborting (the failing stage is named on the wire)
    UNKNOWN STEP | error: composed net smoke FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net/smoke-r9-net.log)
boot-r9-net-smoke-heap-growth-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-heap-growth-x64/smoke-r9-net.log)
boot-r9-net-smoke-high-bar-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-bar-x64/smoke-r9-net.log)
boot-r9-net-smoke-high-frames-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-high-frames-x64/smoke-r9-net.log)
boot-r9-net-smoke-iommu-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-iommu-x64/smoke-r9-net.log)
boot-r9-net-smoke-uefi-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/net-smoke-uefi-x64/smoke-r9-net.log)
boot-r9-net-smoke-x64:
    UNKNOWN STEP | smoke-r9-net-x64: TIMEOUT at stage: udp-echo
    UNKNOWN STEP | error: composed net gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/smoke-r9-net-x64/smoke-r9-net.log)
boot-r9-sd:
    UNKNOWN STEP | sd-r9: FAIL (tree) — timed out
    UNKNOWN STEP | error: sd-r9 FAILED at boot 1 (capture: /home/runner/work/r9/r9/target/gates/sd-r9/sd-r9-boot1.log, run directory: /home/runner/work/r9/r9/target/gates/sd-r9/run.fxm
boot-r9-sd-high-frames-x64:
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 2097152 bytes at 2097152, the one-call bound: 262144 came back, wanted 2097152
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 3145728 bytes at 4194304, clipped at the one-call bound: 262144 came back, wanted 2097152
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 3145728 bytes at 66060288, clipped at the disk's end: 262144 came back, wanted 1048576
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: the first 8 MiB read back against the model: byte 0x00 at 2359296, wanted 0x33
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: the last mebibyte and the page before it: byte 0x00 at 66322432, wanted 0x45
    UNKNOWN STEP | sdtest: FAIL
    UNKNOWN STEP | sd-r9-x64: FAIL (w3) — the program failed (its FAIL lines are in the capture)
    UNKNOWN STEP | error: sd-r9-x64 FAILED at boot 1 (capture: /home/runner/work/r9/r9/target/gates/sd-r9-high-frames-x64/sd-r9-x64-boot1.log, run directory: /home/runner/work/r9/r9/ta
boot-r9-sd-x64:
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 2097152 bytes at 2097152, the one-call bound: 262144 came back, wanted 2097152
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 3145728 bytes at 4194304, clipped at the one-call bound: 262144 came back, wanted 2097152
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: write 3145728 bytes at 66060288, clipped at the disk's end: 262144 came back, wanted 1048576
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: the first 8 MiB read back against the model: byte 0x00 at 2359296, wanted 0x33
    UNKNOWN STEP | sdtest: FAIL #S/sdF0: the last mebibyte and the page before it: byte 0x00 at 66322432, wanted 0x45
    UNKNOWN STEP | sdtest: FAIL
    UNKNOWN STEP | sd-r9-x64: FAIL (w3) — the program failed (its FAIL lines are in the capture)
    UNKNOWN STEP | error: sd-r9-x64 FAILED at boot 1 (capture: /home/runner/work/r9/r9/target/gates/sd-r9-x64/sd-r9-x64-boot1.log, run directory: /home/runner/work/r9/r9/target/gates/s
boot-r9-std-suite-a64:
    UNKNOWN STEP | error: suite FAILED — a binary is not at its pin (the checker named each above; capture: /home/runner/work/r9/r9/target/gates/std-suite-a64/std-suite-a64.log)
boot-r9-std-suite-x64:
    UNKNOWN STEP | note: pid 21 refused: note: bad note stack (stack spoofing refused)
    UNKNOWN STEP | std-suite-x64: FAILED — FAILED at stage: stdsuite — rc wrote no status to /tmp/stdsuite.done (the capture has what `cat` answered)
    UNKNOWN STEP | error: suite FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-suite-x64/std-suite-x64.log)
boot-r9-std-x64:
    UNKNOWN STEP | std-r9-x64: TIMEOUT at stage: fs-dev
    UNKNOWN STEP | error: std FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/std-r9-x64/std-r9-x64.log)
boot-r9-tier1:
    UNKNOWN STEP | tier1-r9: TIMEOUT at stage: float-canary
    UNKNOWN STEP | error: tier-1 r9 gate FAILED (the driver named the stage on stderr; capture: /home/runner/work/r9/r9/target/gates/tier1-r9/tier1-r9.log)
```

### `xtask` on `b300bc56`

The pin's `xtask` run was 10 of 10 green.  The red job's own lines on `b300bc56` (`ci/logs-b300bc56-xtask.read.txt`):

```
    test usermem::tests::a_pin_gives_up_on_a_page_the_pager_keeps ... FAILED
    thread 'usermem::tests::a_pin_gives_up_on_a_page_the_pager_keeps' (20136) panicked at x86_64/src/usermem.rs:494:9:
    test result: FAILED. 312 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.41s
```

---

## 8. The perfbench, before against after

What it costs to depend on the per-CPU accounting (`SMP-14`) on this host, read as the owner reads a bench.  One boot is the swap gate's machine through the committed perfbench driver (`gates/x86_64/perfbench-r9.expect`), three runs in that boot; the sides alternate, after and before, so a drift of the host falls on both; both vCPUs of the `-smp 2` guest sit on one P-core.  After is `b300bc56`; before is the same tip without the accounting (`2148463b`, never to land; the two differ by `c7379d2b`'s patch alone).

```
ns per call                     after med         lo         hi   before med         lo         hi      delta      pct
nsec                                   82         82         82           83         82         83         -1    -1.2%
fork_exit_await                    717100     711572     729209       721855     709793     722950      -4755    -0.7%
pwrite_100                            753        748        758          751        749        765         +2    +0.3%
pwrite_4k                             763        762        769          762        760        763         +1    +0.1%
pwrite_12k                            970        964        970          960        958        960        +10    +1.0%
pread_12k                           25069      24872      25090        25062      24960      25066         +7    +0.0%
touch_shared round=1                 1445       1423       1581         1541       1463       1588        -96    -6.2%
touch_shared round=2                 1470       1397       1488         1453       1416       1485        +17    +1.2%
pwrite_100_shared                    1083       1080       1085         1105       1102       1106        -22    -2.0%
touch_private round=1                2733       2676       2799         2745       2664       2828        -12    -0.4%
touch_private round=2                2389       2301       2395         2382       2335       2554         +7    +0.3%
attach_detach                        2423       2416       2441         2445       2434       2476        -22    -0.9%
attach_detach_shared                 5186       5109       5272         5358       5329       5394       -172    -3.2%
```

Of 13 measures, the delta of the medians runs from -6% to +1%.  In 6 of them each side's median lies between the other side's lowest and highest boot median — not in: `nsec`: after 82, before 83; `pwrite_12k`: after 970, before 960; `pread_12k`: after 25069, before 25062; `touch_shared round=1`: after 1445, before 1541; `pwrite_100_shared`: after 1083, before 1105; `attach_detach`: after 2423, before 2445; `attach_detach_shared`: after 5186, before 5358.  The after median is above before's highest boot in 2 measures (`pwrite_12k` +1%; `pread_12k` +0%), and below before's lowest boot in 4 (`touch_shared round=1` -6%; `pwrite_100_shared` -2%; `attach_detach` -1%; `attach_detach_shared` -3%).

The largest of those is +1%.

The venue:

```
date:   2026-12-12T16:03:26-05:00
after:  /home/req/code/r9/target/ap-debug/wt-stress b300bc5634fad390ca6ad0bb1f3d49f107e7529a  /nix/store/8idmwd0ichmgd7hk7z7j091rwrj3ziky-boot-r9-swap-x64/bin/boot-r9-swap-x64
before: /home/req/code/r9/target/ap-debug/wt-perf-before 2148463bf58af03b8f1417b22fdfddfe0102bea0  /nix/store/72y98n7cki2qaflqzmfdy8s463gxv3hw-boot-r9-swap-x64/bin/boot-r9-swap-x64
host:   Linux 7.4.0-rc6 qemu 11.1.2
load:    4.14, 2.86, 2.90
shape:  q35, KVM, -cpu host, -smp 2 on taskset 2,3 (one P-core), 1G, 200000 frames, zram 8M, R9_PERF_RUNS=3, 3 boots a side, alternating after/before
```

DONE 3 boots a side

---

## 9. Findings put to the owner

### For the owner

1. **CI is red since `6b08a144` (pushed 2026-12-10 21:20 UTC); the last green `gates` run is `ac8d41bc` (pushed 2026-12-10 13:18 UTC).**  On `b812b5a3`, 18 of
   35 gate jobs pass.  The reds rose from 5 to 17 with the Phase 11 landing (`d376dfbf` to `f85de63e`, 105
   commits): 7 jobs now end at `TIMEOUT at stage: udp-echo` and 0 at `Node A never announced`, and none of
   those was red before the landing.  Neither class was reproduced on this host.

2. **The `udp-echo` wedge, as CI's own log shows it.**  In `boot-r9-net-smoke-x64` the kernel's idle dump
   names a `cat` (argv `/bin/cat`, a child of the fixture's `rc`) blocked on the console — `cons_wait=true` —
   beside a living `udpecho`.  The fixture's udp leg starts `ip/udpecho &` and closes a block with
   `} <>[4]/net/udp/clone || {` (the Harvey tree the flake pins, `build/x86_64/root-tree/lib/netip-loopback.rc`):
   a `cat` waiting on the console is a
   `cat` whose standard input is not the udp clone.  That the Rust `rc` does not apply `<>[4]` with `<[0=4]`
   as the C `rc` does is my reading, not a finding: no host-side pin of the Rust `rc` on that construct was
   run.  The jobs: `boot-r9-net-smoke`, `boot-r9-net-smoke-heap-growth-x64`, `boot-r9-net-smoke-high-bar-x64`, `boot-r9-net-smoke-high-frames-x64`, `boot-r9-net-smoke-iommu-x64`, `boot-r9-net-smoke-uefi-x64`, `boot-r9-net-smoke-x64`.

3. **The kernel's note rule kills what it refuses.**  `deliver_notes` delivers a pending note only into a
   handler in executable text with its whole stack window in one recognised stack; otherwise it prints
   `note: pid N refused: note: bad note stack (stack spoofing refused)` and the process dies with that text
   (PROC-04, the owner's design).  CI's `boot-r9-std-suite-x64` ends on it (pid 19 on the pin, pid 13 at
   `d376dfbf`).  On this host two boots of the services image each lost one of the sweep's `hlisten` listeners
   to it during the legacy gate's experiments (pid 54, pid 52), a moment after the host first dialled the
   guest.  Which note those processes were posted, and why that one, is not established.  Reported, not
   touched.

4. **The legacy 9P gate (`06-07`, `DIST-07`) cannot pass against the services image as either stands.**  Its
   three mechanics faults are fixed (`b812b5a3` on `main`, `6802b16b` here) and its four in-guest stages pass;
   its host leg then has nothing to dial.  The plan's venue is `hostfwd port 564` (`06-07-PLAN.md`: "dialing
   QEMU hostfwd port 564"), a port this host's unprivileged user cannot bind; and the image's sweep is
   loopback-only by its own words ("NO srv9, NO 9front tree, NO NIC: serial is the only egress"): it never
   binds the ether and its one listener announces `tcp9901` and `tcp9902`.  Which image is to serve 9P on
   564 to a NIC — the chain image the mesh gate boots, or a service added to the sweep — is the owner's call.

5. **Under TCG the three certified stream gates do not pass as the gates and the console stand, and the CRL
   gate's one TCG pass is hollow.**  Under KVM each passed twice.  Under TCG, in 5 of 5 Node B captures (the positive gate, 2 runs; the CRL gate, 1 run; the re-key gate, 2 runs (one interrupted)),
   `rc` answered
   `missing newline at end of line` twice — no KVM capture has it once — and Node B's own factotum then refused
   `begin` on every dial (`mesh: mount retry: aead: factotum begin refused`).  The feed loader types each key as
   lines of 91 characters, 120 ms apart, and confirms only the `cat … && echo B-n` that follows
   (`gates/mesh/two-vm-l2-x64-b.expect`, `load_feed`): whatever reached `/tmp/k` is loaded, so a line that lost
   bytes loads a broken key.  `rc`'s parser says those words for a line that ended inside a quote
   (`sys/src/libstd_r9/examples/rc/src/parse.rs`): a typed line lost its tail.  **So the CRL gate's TCG run
   passed for another reason than its KVM runs**: under KVM the server refuses the revoked client
   (`aeadloop: loopback eof before a message completed`), under TCG Node B's own factotum refused before a
   message left, and the driver accepts both.  **A probe shows the loss itself** (the table below the captures):
   to the same image at the pin, twelve lines typed 120 ms apart with no wait: under TCG 8 of 12 were not run
   (7 of them never echoed back), under KVM 0 of 12 were not run; typed 600 ms apart, under TCG 12 of 12 ran;
   each confirmed before the next, 11 of 12 ran.  Where a lost byte dies is still not pinned to a line of
   code: the kernel's console receive ring drops a byte when it is full (`x86_64/src/uart16550.rs`,
   `rx_ring_buffer`), the Rust `rc` reads its input a byte at a time (`startup.rs`, `interactive`), and a line
   typed while `rc` runs a foreground command is read only when `rc` returns to the console.  CI runs these
   gates' aarch64 twins under TCG; they die earlier, at `Node A never announced`.

6. **The triage plan's citations have drifted.**  `08-WINDOWS-TRIAGE.md` §4 puts the stress app at
   `flake.nix:1653-1664`; it is at `flake.nix:1676`.  Three of the fix hashes it credits are not ancestors of
   `main` — `194987d`, `12440e3`, `8ba6085` — the pre-landing hashes of commits that landed as `a66d8463`, `94bcfb3c`
   and `cc5ca4c9`.

7. **`#c/sysstat`'s `irq` is cpu0's alone, and `idle` and `irq` are not disjoint.**  In every evidence leg
   at the pin cpu0 carries `irq` under load (at most 40; 40 in `sys8-kvm1` under eight loops) while the
   secondaries read at most 0.  CPU 0's tick runs what the other ticks do not — the timeout sweep, the net-deadline sweep, the
   sealed-session poll, the console receive sweep and the cross-CPU watchdog check
   (`x86_64/src/platform/q35/timer.rs`, `tick`) — and all of it is inside its interrupt window.  The idle
   window spans `hlt`, so the interrupt that ends an idle wait lies in both windows and the two can sum
   above 100: one boot at `015cbfbd` read cpu0 `idle=85 irq=77` (`s/sys8-kvm1/run.out`).  An observation
   with its mechanism; nothing is changed.

8. **Smaller.**  At the pin a gate's image assembly rewrote the tracked
   `sys/src/libstd_r9/examples/ventitest/Cargo.lock` (cargo added a dependency the committed file lacked), so
   every pinned tree needed a guard or a restore; `92095d91`, pulled down during the review, records the
   dependency.  CI keeps a red gate's capture only for the quick gate:
   every other red names a `capture:` path on a runner that no one can read afterwards.  Under TCG a typed
   line now and then reaches `rc` mangled (`rc: #d/0: missing newline at end of line`) with the kernel's
   deliberate `sched: switch` marker printed inside its echo; the stream drivers type the command again,
   and the red run and a green run both show it.

9. **The stress gate wedges at eight CPUs, and the wedge is a print.**  In the series the `-smp 8` leg stalled on
   its first run; `-smp 1`, `2` and `4` were clean (25, 50 and 25).  A diagnostic leg at `b300bc56`, the same shape,
   stalled in 19 of its 25 runs; its control at `b812b5a3`, the tip before the kernel fix, stalled too, in 2 of its 8 runs — the wedge is older than the fix.  The two legs' rates looked unlike (19 of 25 against 2 of 8, p = 0.015) and did not survive being run again at the two tips alternately on an otherwise idle host — 4 of 8 against 7 of 8 (p = 0.28); with the two legs, 23 of 33 against 9 of 16 (p = 0.52).  **The tip does not decide the rate**: the push changed neither the wedge nor its frequency, and what the frequency follows is not read (§3.2).  Read in a held guest:
   all eight CPUs in the scheduler, one writing a `sched: switch` line to the serial port and seven waiting for
   that print's lock; every process stopped at the first instruction after a syscall that had returned it a good
   result (`ax` = 0x17, 0x800, 0x8000); nothing waiting to be woken.  With the host's reading of the serial stopped for a few
   seconds the wire runs at full speed and most CPUs go idle, and with it read again the stall returns.  What
   keeps it going is one printed line from each of eight CPUs a cycle — about 1.8 ms by the capture's own rate —
   against a tick re-armed for 1 ms on every tick.  The print is older than the tick's rate (`timer.rs`: "Until
   2026-12-10 q35 ticked at 100 Hz"); that a 10 ms tick left the lines room and the 1 kHz tick does not is my
   arithmetic, not a measurement at 100 Hz.  It is not `#66`'s signature — no reset, no trap — and whether a leg
   stopped by it fails the re-baseline is the owner's reading of the plan.  §3 has the evidence; nothing in the
   kernel or in the gate is changed.

10. **The tip the series ran at (`b300bc56`) changes CI's picture, and its kernel fix is behind the new reds.**
    `gates` is 17 of 35 green there (the pin: 18 of 35) and `xtask` 9 of 10 (the pin: 10 of 10); one run a tip,
    each red read from its own log (§7).  **Newly red, and the fix's doing.**  `76606453` bounds each `pread` and
    `pwrite` at 256 KiB (`x86_64/src/syscall.rs`: `const MAX_IO_PIN: u64 = 256 * 1024;`, the same constant in
    `aarch64/src/syscall.rs`; the pin has no such bound).  `sdtest`, which the push does not change, pins the
    device's one-call bound at 2 MiB (`sys/src/libstd_r9/examples/sdtest/src/main.rs`: `(W3, "the one-call
    bound")`; the drivers' `stage w3` and `stage w4`), so its 2 MiB write now moves 262144 bytes and the
    read-back against its model fails after it: `boot-r9-sd-high-frames-x64` and `boot-r9-sd-x64` are red for the first time (the aarch64 `boot-r9-sd` is red on
    both tips).  And the unit test `usermem::tests::a_pin_gives_up_on_a_page_the_pager_keeps` asserts
    `PIN_TRIES + 1` ensures of a page ("asked for again each time"): by the fix's diff the page's
    `ensure_user_resident` moved into the first line of the pin's loop and the whole-range one before the walk
    went away, so the count is `PIN_TRIES` — 4 against 5 on CI's runner; `xtask`'s `tests` is red for the first
    time too (312 passed, 1 failed).  Whether the bound or the two tests give is the owner's call; nothing is
    changed.  The series and the perfbench are not touched by it: `tcpblast` reads 2048 bytes and writes 32768 a
    call (§3.3), and both sides of the perfbench carry the fix.  **Newly green:** `boot-r9-mesh-two-vm-stream-crl-a64`.  **Red on both, ended
    elsewhere.**  4 jobs said `Node A never announced` at the pin; on this run the driver's error names a later
    node: `boot-r9-mesh-three-vm-vde-a64` at `Node B never announced its chain export`; `boot-r9-mesh-three-vm-vde-star-a64`, `boot-r9-mesh-two-vm-stream-a64`, `boot-r9-mesh-two-vm-stream-rekey-a64` at `Node B failed`.  `boot-r9-net-smoke` ended at the fixture's `netip: FAIL selftab` where the pin had the `udp-echo` wedge; `boot-r9-tier1` at `TIMEOUT at stage: float-canary` where the pin had `T1-FAIL units`.  That these moves are the fix's is consistent with its aarch64 half and not shown.

---

## 10. Where the evidence is

Two places.  The small files the tables above are built from are committed beside this record, under `evidence/2026-12-12-x86-review/`, each under its name in the review's tree; the raw captures, each run's serial log and each red job's failed-step log, stay in scratch.

| what | where, under `target/ap-debug/review-1212/` |
|------|------------------------------------------|
| the `#25` series | `x/series-<shape>/`: `venue.txt`, `table.txt`, `verdict.txt`, a `run-NNN/` a run |
| the eight-CPU wedge | `w/`: `capture-run001.txt`, `wire-run001.txt`, `stall-run001.txt`, `hostecho-run001.txt`, `held-samples.txt`, `held-read-1.txt`, `held-read-2.txt`, `held-frames.txt`, `pause.txt`, `pause-samples.txt`, `stubs.txt`, `selflines.txt`, and the readers (`records/capread.py`, `pcapread.py`, `pcapstall.py`, `selflines.py`; `w/read8.py`, `read8c.py`, `sample8.py`); the two legs under `x/series-smp8h/` and `x/series-smp8pin/` |
| the perfbench | `perf/ab/`: `TABLE.txt`, `verdict.txt`, a directory a boot |
| lane S | `s/pin/` (`venue.txt`, `table.txt`, a leg a directory); `s/table.txt` is its first two parts at `015cbfbd` |
| lane M | `m/`: `RED-015cbfbd.txt`, `table.txt`, `table-015cbfbd.txt`, `legacy-fix/table.txt`, the run directories it names |
| lane G | `g/`: `matrix.log`'s runs, a `*.run.log` and a capture directory a run; `matrix.log` |
| CI | `ci/`: `compare-015cbfbd-b812b5a3.txt`, `compare-b812b5a3-b300bc56.txt`, `logs-<tip7>.read.txt` and `logs-<tip7>/` (each red job's failed steps' log; `logs-b300bc56-xtask.read.txt` the `xtask` job's), `check/` (the API's answers) |
| the scripts | `x/` (`conductor.sh`, `series.sh`, `series-diag.sh`, `queue.sh`, `queue-control.sh`, `stress-r9-smp-hold.expect`, `parsecheck.expx`), `s/run*.sh`, `m/run*.sh`, `g-finish.sh`, `perf/ab.sh`, `records/` |

Scratch is untracked and was swept once before on this host; nothing above rests on it being kept — the record carries each reading, and the bundle carries each file a table was built from.
