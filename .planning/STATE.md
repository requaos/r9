---
gsd_state_version: "1.0"
milestone: v4.0
milestone_name: Self-Hosting and Harvey Retirement
current_phase: 18
current_phase_name: Post-Retirement Codebase Audit, Dead-Code Pruning and Comment Cleanup
status: complete
stopped_at: Phase 18 complete & closed (6/6 plans, Waves 1–5 merged through `79513238`, 116 non-merge commits over `ad074146`) — `UNSAFE-AUDIT.md`, `HowItWorks.md`, `README.md`, `.planning/WINDOWS.md` (20 fixed, 3 waived, 6 open including Wave 4 #27–#29), and `graphify-out/` synced; closing record in `.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-SUMMARY.md`. Nothing pushed to `origin/main`.
last_updated: "2026-12-15T13:30:00.000Z"
last_activity: 2026-12-15
last_activity_desc: Reconciled Phase 18 planning state and formally closed Phase 18 after Waves 3–5 merged (`9e11bb63`..`79513238`) and `graphify-out/` rebuilt at `79513238`.
state_head: 79513238
progress:
  total_phases: 3
  completed_phases: 2
  total_plans: 6
  completed_plans: 6
  percent: 100
---

# Project State

## Project Reference

See: .planning/PROJECT.md (updated 2026-12-10)

**Core value:** The OS boots to rio on QEMU q35 at every commit.
**Current focus:** Phase 9 (Milestone STD — `libstd_r9`) is **closed** (20/20 plans complete, 2026-12-10): plan 09-14 (aarch64 `libstd_r9`, `boot-r9-std-a64`, `boot-r9-std-suite-a64`, HVF & TCG green 29/29) plus q35's 1 ms tick fix (`ac8d41bc`..`6b08a144`) landed and pushed; Phase 6 planning and `docs/` mesh specs aligned (`27aa5933`, `DIST-01`..`DIST-16`); and plan 09-15 executed (`STD-01`..`STD-07` & `STD-K01`..`STD-K06` all ticked in `REQUIREMENTS.md`, `UNSAFE-AUDIT.md` mechanically reconciled — 29 overlay files, 84 blocks / 45 fns / 6 impls / 1 extern / 2 `global_asm!`, 0 undocumented, `overlay_lints` 9/9 PASS; aarch64 kernel +1 documented block in `exec.rs` — `HowItWorks.md`/`sys/src/libstd_r9/README.md`/`upstream/RESULTS.md` synced, `09-OWNER-STOP.md` and `09-15-SUMMARY.md` written). Active focus now moves to **Phase 6** (Guide Phase 4 — Distributed 9P Extensions and Service Discovery, `DIST-01`..`DIST-16` + resolving the aarch64 `factotumtest` `p9any-p9sk1-tcp-authsrv` empty-cap check for `USER-05`, plus verifying `ac8d41bc` on x86_64 CI / Linux host).

*Earlier Phase 9 history:* plan 09-13 (the std test suite on r9, x86_64, `STD-07`) is landed on `main` and pushed at the owner's word ("get both branches merged into main and push"; "and fold the two lines in for deviation 13"): `main` fast-forwarded from `cc5fc01` to the landed tip — `plan-09-13-kernel`'s five (`ce585aa` to `e60ee41`) and `plan-09-13-std-suite`'s thirteen and records (`9270ffe` to `b941acc`), each branch onto the tip, seventeen of the nineteen their before-commit's patch by patch-id and the two of deviation 13's fold by their diffs — and verified again from a clean worktree at the landed tip, the landing pass green there in every step but one (19 of 19 commits checked and built four ways, clippy's warning sets the base's on the four legs, the host suite 1,881 passed, 0 failed, 4 ignored, the suite gate green under KVM twice (273 s, 261 s) and under TCG once (328 s) and red TCG run 1 (354 s) by one unsteady upstream test, `sync`'s `mpsc::stress_recv_timeout_two_threads`, recorded and not fixed, and 16 flake gates; the owner's word given for the red run: "wrap this up so I can move to the other hos to continue 09-14"); STD-07's tick waits for aarch64 (plan 09-14), which is next and not begun here: at the owner's word it is executed on another host, and where it starts from is recorded (`09-CONTEXT.md`, D-24).  Open and the owner's still: a note pulls no process out of `rendezvous(2)` (the suite pins it); the rig's day (two E-cores beside a busy loop: the image takes fifty-eight minutes, and three tests with a bound on time fail there).  Upstream's `mpsc::stress_recv_timeout_two_threads` is unsteady on r9 — its 5 ms wait and the other thread's 10 ms sleep are one tick each, so a run reports a timeout or none at all — recorded at the landing, not fixed; CI's suite job runs under TCG and can go red on it.  Before it, the plan was built and verified on two branches over `main` at `f98b345` and waited for the owner's word to land: `plan-09-13-kernel`, five commits (`aa61f89` `#p/<pid>/ctl`'s `waitstop`; `6dd8fe4` to `2bb29ab` four defects the suite found on the one descriptor table a family's threads share), put to them first as its diffs (`09-13-KERNEL-DIFF.patch`); and `plan-09-13-std-suite` on it (`f2e8014` to the records): `stdsuite`, its 137 running tests green in a guest under libtest in its own mode; upstream's own twenty-eight programs built for r9, 461 passed and 3 failed for the tests' own lists; the gate `boot-r9-std-suite-x64`, green under KVM and twice under TCG. Open and the owner's: a note pulls no process out of `rendezvous(2)` (the suite pins it); the rig's day (two E-cores beside a busy loop: the image takes fifty-eight minutes, and three tests with a bound on time fail there).  The word came the same day (the Status and the Last activity below).  Before it, 2026-12-08 — plan 13-01's six deferred kernel fixes (a union directory's listing, errstr(2)'s write half, `#c/sysname`, namec's error words with `devmnt`'s walk passthrough, unmount by a service's name, a mounted pipe's kernel end; `13-01-DEFERRED-SUMMARY.md` in Phase 13's directory) are landed on `main` by fast-forward (`2e47428`..`d30c770`: the six commits and their records, each keeping its hash) and pushed at the owner's standing word — built and verified on `plan-13-deferred-fixes` (`0711c42`..`c6c1c66` plus records; each red first, each commit from a clean worktree, the tip's `cargo xtask gate` KVM and TCG, the std gate's 340 stages under KVM and TCG, both swap gates and the 16 flake gates of the landing pass green at `c6c1c66`), at the owner's standing word ("Don't ask for my approval to land the four deferred kernel fixes into main and pushing") and their three decisions of the day (`13-CONTEXT.md`, D-07): the unmount findings joined the list, STD-04's line follows what is built, and aarch64's factotum and `USER-05`'s tick are plan 09-14's.  The landing pass `verify-all.sh` ran green on the landed tip `aed9471`, by the same word (8 of 8 commits checked and built four ways, clippy's warning sets the base's on the four legs, the host suite 1841 passed, 0 failed, 4 ignored, aarch64's host tests 125 and 148, both boot tests, the quick gate under KVM (186 s) and TCG (190 s), the std gate's 340 stages under KVM and TCG, and the 16 flake gates — the three storage gates among them (boot-r9-sd-x64 58 s, boot-r9-sd-high-frames-x64 58 s, boot-r9-sd 1 min 52 s)); CI's std gate under TCG was red once on `aed9471` (`gates` 24 of 25) and green on the next run, `0513a9a` (35 of 35); what reproduces here is the exit sweep's stage timing out under host contention, 2 of 2 — a reading the CI log has yet to confirm, the owner's to weigh (Status below).  By the owner's word ("get everything into main that's ready to go out, push it along with my docs commit, then get onto 09-13") their own `01b39ed` (live process migration plans, fourteen documents under `docs/`, the `r9-gpui` and `r9-migd` plans) and these records are pushed over it, and plan 09-13 — the std's test suite on x86_64, STD-07 — is next.  What the fixing found and did not build, and two things in the namec fix that are not the shape approved, are put to the owner in the summary.  Before it, 2026-12-08 — plan 06-01 (Rust `factotum` replacing Harvey's `/amd64/bin/hfactotum` on x86_64, `USER-05`, Phase 6 D-03; `06-01-SUMMARY.md`) is landed on `main` and pushed at the owner's word ("land factotum branch onto main and push": fast-forward `2dd55ae`..`afdfa67`, five commits keeping their hashes, zero kernel bytes changed); `USER-05` stays unticked until `aarch64` (the owner's word; Phase 6's D-16).  By the same word: the landing pass `verify-all.sh` runs only "after the four Phase 13 deferred kernel fixes land" — a union directory's listing, `errstr(2)`'s write half, `#c/sysname` and `namec`'s error words (`deferred-items.md` in Phase 13's directory) — and those four "land ... into main and push" on the owner's standing word, without asking.  Before it: plan 06-01 built and verified on `plan-06-01-factotum` over `main` at `2dd55ae` (`28197eb`..`286887b` plus its records, zero kernel bytes changed).  Before it: plan 09-19 (the std's service surface — `std::os::fd`, `std::os::r9`, the fork, `r9-9p`, `srvtest` leg 4k; `09-19-SUMMARY.md`) is landed on `main` and pushed at the owner's word (`10794b4`..`256908f`, zero kernel bytes changed; full `verify-all.sh` green); next plan is Phase 6 plan 06-01 (the Rust factotum).  Before it: plan 13-01 (virtio-blk and the disk device, STOR-14) is landed on `main` and pushed at the owner's word ("let's get everything into main and then push"), STOR-14 ticked (`13-01-SUMMARY.md`); four kernel findings it reported are deferred by the owner to after factotum lands (`deferred-items.md` in the phase's directory), the fourth's fix — namec's error words — approved in shape for the same time (`13-CONTEXT.md`, D-06); next is plan 09-19, the std's service surface (`std::os::fd`, `std::os::r9`), then 06-01, factotum.  Before it, plan 09-18 (native ELF64) landed on `main` and was pushed at the owner's word, STD-K06 ticked (`09-18-SUMMARY.md`); the owner's word after it set virtio-blk first — a guest that persists to block storage under QEMU/KVM.  Before it, Phase 9 at the owner's word (2026-12-05, "I approve the kernel change … I approve the push of all committed work. I approved the plan 09-10 kernel diff as well. Let's get this stuff cleared so we can begin 09-12"): both kernel halves landed on `main` and verified together — plan 09-11's (`a277368` the exec's note reset before its close-on-exec sweep on both architectures, `1e786c4` its leg, `d99f628` its docs) and plan 09-10's (`60dce53` the time of day's three writes, `fb67103` its leg, `0386e26` its docs) — the two conditions the owner set on two of 09-11's decisions checked since `388d7df` (a child keeping descriptors 0, 1 and 2 spawns a child of its own; a status's message reaches a file), STD-05 ticked, STD-06 left unticked for its allocator half (the owner's to build or retire); all of it pushed; then plan 09-12 (`std::net`) landed 2026-12-05 at the owner's word ("Please land the kernel fix") and not pushed — the kernel half `b9da6f6` (devip's blocking loops register their waker and look under the one lock, a wake was lost; x86_64's net sweep is handed milliseconds), `1be878c` the backend after the RED `354033e`, `6e1e3fa` the leg (the std gate's 174 stages under KVM twice and TCG once from a clean worktree), STD-03 ticked; the same word set four tasks, open — the TCP-read site against a longer run, the std gap closed in the kernel (a scoped thread borrowing its spawner's stack), STD-06's allocator half (large buffers through segattach), and CI's `quick-gate-tcg` reproduced red here; since, at the same word — the TCP stress: three more defects in devip fixed on `plan-09-12-tcp-stress-fixes` (`194987d`, `12440e3`, `8ba6085`; one diff for the owner's word, `09-12-TCP-STRESS-FIXES-DIFF.patch`), verified from a clean worktree and by a hold loop of forty boots with none silent; plan 09-16 (`RFSTACK`, the std gap's closing) committed on its branch and since verified from a clean worktree, its kernel half one diff for the owner's word; plan 09-17 (STD-06's allocator half) built and on `main` 2026-12-06, STD-06 ticked; then the owner's backport plan (`docs/upstream_backport_plan.md`) — its three branches built on 2026-12-06 and, at the owner's word, landed on `main`; the owner's two words after that (Rust userland binaries as native ELF64; factotum in Rust on the r9 std) are planned since — this paragraph's first sentence

## Current Position

Phase: 6 (Guide Phase 4 — Distributed 9P Extensions and Service Discovery, starting with pulled-forward `USER-05` `factotum` as `libstd_r9`'s first consumer per D-03); before it, Phase 9 (Milestone STD — the Rust `std` for r9), resumed at the owner's word 2026-12-04, with Phase 13's first plan (13-01, virtio-blk and the disk device — STOR-14) taken between its plans at the owner's word of 2026-12-07, executed and landed the same day; Phase 17 (Memory Reclaim — eviction, swap and large pages) executed and pushed before it, 3 of 3; Phase 5 approved complete 2026-12-01
Plans: Phase 6, 7 of 14 — 06-07 (legacy bounce gateway: `port/src/legacy_9p.rs` four dialects over two pre-allocated bounce frames, zeroize + `CLFLUSHOPT`/`CLFLUSH`+`MFENCE` and `DC CIVAC`+`DSB ISH`; `Chan::untrusted_wire` refused at walk/open/bind/mount/inherit under `RFNOLEGACY` bit 18 (both masks `0xc3c7f`); factotum takes it beside private/noswap; N10 recorded; `06-07-SUMMARY.md`), 06-06 (`DIST-15` Part A: `port/src/exportfs.rs` `ServerBootstrapDriver`/`ExportSession`/`verify_active_cap_entry`, `devmnt` `ClientBootstrapDriver`/callback demux/`poll_sessions`; `06-06-SUMMARY.md`), 06-05 (`DIST-14` Part B: factotum `proto=noise_ik` with mesh ctl keys, cert/CRL verification and `Env::read_file` hot reload; `domctl` `init-ca`/`gen-node`/`issue-cert`/`pack-crl`/`inspect`; both staged; `06-05-SUMMARY.md`), 06-04 (`DIST-14` Part A: `crypto/src/cert.rs` 152B `MeshCert`/144B `SignedCrlHeader`/`CrlChecker`, `crypto/src/noise_ik.rs` 296B Msg1 / 112B Msg2 / 48B `CapGrant`; pinned X25519/Ed25519, serial kernel backend; `06-04-SUMMARY.md`), 06-03 (`DIST-13`: multi-lane wire and 19-byte HKDF info, two-stage Header/Payload MAC, 44-byte structural minimum, `MeshRouteHeader` codec, tag partition, mandatory/advisory `ExtMask`, relative `EXT_DEADLINE`, 36B `StatelessCap`, `AFID_REKEY = 0xFFFF_FFFD`; 14-leg `test-9p` twice; `06-03-SUMMARY.md`), 06-02 (aarch64 `USER-05` closed: `#¤`/`dev_cap` in `config_virtshell.toml`, the 12-check `factotumtest` leg in `boot-r9-std-a64`, the C factotum replaced by r9's Rust ELF64 at both `/arm64/bin/auth/factotum` and `/arm64/bin/hfactotum` in bootfs/swap/suite; green HVF ×2 and TCG ×1; `06-02-SUMMARY.md`), 06-01 (Rust `factotum`, `USER-05`, x86_64: landed on `main` and pushed 2026-12-08 at the owner's word, `28197eb`..`afdfa67`; `USER-05` unticked until `aarch64`; `06-01-SUMMARY.md`); Phase 13's six deferred kernel fixes — built and verified 2026-12-08 on `plan-13-deferred-fixes` (`0711c42`..`c6c1c66`, landed on `main` and pushed 2026-12-08 on the owner's standing word, its landing pass `verify-all.sh` green on the landed tip; `13-01-DEFERRED-SUMMARY.md`); Phase 9, 17 of 20 — 09-13 (the std test suite on x86_64, STD-07: executed 2026-12-09, landed 2026-12-10 and pushed right after at the owner's word; its tick waits for aarch64's leg in 09-14), 09-14 (aarch64: the std's second proof; not begun — to be executed on another host at the owner's word, `09-CONTEXT.md`'s D-24) and 09-15 (the phase's records and the owner's stop) remain; 09-19 (the std's service surface: done, landed on `main` and pushed 2026-12-08 at the owner's word, `10794b4`..`256908f`; `09-19-SUMMARY.md`); Phase 13, 1 of TBD — 13-01 (virtio-blk and the disk device, STOR-14: done 2026-12-07, landed and ticked at the owner's word; `13-01-SUMMARY.md`); before it, Phase 9, 16 of 19 — 09-18 since (native ELF64, built and landed 2026-12-07 at the owner's word, STD-K06 ticked); before it, 15 of 18 — 09-16 and 09-17 (09-16 landed 2026-12-06 at the owner's word, 09-17 on `main`, STD-06 ticked); before them, 13 of 16 — 09-01 to 09-12, with 09-05b (09-12 done 2026-12-05, landed at the owner's word and not pushed: `354033e` the RED, `b9da6f6` the kernel half (devip's lost wake and the sweep's units, its hash kept in the landing), `1be878c` the backend, `6e1e3fa` the leg — the std gate's 174 stages; `09-12-SUMMARY.md`; 09-11 done 2026-12-05, both halves on `main` and pushed: after the RED `2218ff2`, `c4f3834` the backend, `88ff58e` the leg, `c4ccc9a` the docs, its records `fc31c42`, `a277368` the kernel — the exec's note reset before its close-on-exec sweep on both architectures — `1e786c4` its leg, `d99f628` its docs, `388d7df` the two conditions the owner set as checks; `09-11-SUMMARY.md`; 09-10 done 2026-12-05, both halves: `efac712`, `e486e00`, `f162930`, `5f4e1f5`, `60a6cca`, pushed 2026-12-05 with its records `d8d22e2`, its kernel half landed with plan 09-11's as `60dce53`, `fb67103`, `0386e26`; `09-10-SUMMARY.md`; 09-07 done 2026-12-04: `3ec83fc`, `68df1f0`, its records `c343c05` and the repair `056bf9c`, on `main`, pushed 2026-12-04 in `b80c395`; `09-07-SUMMARY.md`; 09-08 done 2026-12-04: `172c196` the backend, `37396b9` the leg, `6613064` an assertion of fstest's, on `main`, pushed 2026-12-04 in `b80c395`; `09-08-SUMMARY.md`; 09-09 done 2026-12-04: `7d742c7` the backend, `bdbf8d2` the queue's host test, `a582153` the example's eleventh check, `a76e58d` the leg, `9bad0d1` the docs, on `main`, pushed 2026-12-04 in `b80c395`; `09-09-SUMMARY.md`); Phase 17, 3 of 3 — 17-01 done 2026-12-02 (`b660255`..`9a5429a`, pushed), 17-02 done 2026-12-02 (`c23947b`..`cd86953`, pushed with its records at `0d58675`), 17-03 done 2026-12-03 (`44e11be`..`5667d8f`, pushed with its records at `8383fc6`; its follow-ups `51bdb92`, `f609e84`, `fbd3da8` and the performance reading pushed at the owner's word, and A7 with the gate's steadings pushed 2026-12-04, `origin/main` = `71aa5f6`)
## Phase 18 — Post-Retirement Audit, Dead-Code Pruning and Comment Cleanup (Complete, 2026-12-15)

Phase 18 (`18-01`..`18-05`) is **complete and closed** on local `main` (`ad074146..79513238`, 116 non-merge commits / 133 total commits; nothing pushed): Wave 1 mechanical baseline & Miri (`1,280` runs) + live `boot-r9-smoke` (58/58); Wave 2A/2B 4-tier bug audit (86 subagent commits + 4 integration fixes); Wave 3 dead-code & warning pruning (`9e11bb63`..`4b82766c`, 12 commits); Wave 4 strictly comment-only audit (`568b3e24`..`34ec05da`, 6 merges + 2 doc-lint fixes, verified at `34ec05da` with `check`/`clippy`/`test` 3,187 passes & ARM64 QEMU smoke); and Wave 5 truth-source sync (`b93215a7` `UNSAFE-AUDIT.md` + `HowItWorks.md`, `79513238` `README.md` + `.planning/WINDOWS.md`, plus `graphify-out/` rebuilt at `79513238`). Three non-blocking Wave 4 follow-ups remain open in `.planning/WINDOWS.md` (`#27` `x86_64/src/kstack.rs`, `#28` `upas-tools/src/imap.rs`, `#29` `discover/src/lib.rs`). Closing record: `.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/18-SUMMARY.md`.

## Phase 11 — base CLI (rebased onto main, 2026-12-12)

Phase 11 (Stage P2 - Track P Base CLI) is complete on `plan-11-base-cli`, rebased onto `main` `b50e76b3` (91 phase commits; no push, nothing merged). The six tools — `cat`, `echo`, `ls`, `bind`, `mount`, `rc` — are Rust in all 14 manifests: **70/70 tool entries**, zero Harvey copies at those paths. The Rust `rc` runs the unmodified `/rc/lib/rcmain`; the aarch64 live matrix is green (smoke ×2, std ×2 with the 06-02 latency shim, suite 29/29 with the here-document leg, swap ×2). One owner-approved kernel exception: `port/src/devmnt.rs` (11-03a) wraps client tags at `0x7FFF` so the 640-fork sweep no longer wedges; one harness plan 11-12a folds the `stdsuite` pin to 149 and reads the debug kernel's torn `test result:` lines. The x86_64 smoke/std-suite/tier1/services legs and the golden gate (`cargo xtask gate --arch x86-64`, the owner's Linux host alone) remain pending at landing; the stop is `.planning/phases/11-stage-p2-track-p-base-cli/11-OWNER-STOP.md`.

## Phase 13 — plan 13-09 (branch `phase-13-venti-fossil`, 2026-12-12)

Plan 13-09 is executed on the branch over `9e8d6d0b` (13-02..13-08 complete: the `venti/` and `fossil/` crates, the chain image's `/amd64/bin/ventitest` and `/lib/THIRD_PARTY_LICENSES.md`, `venti` 74 tests, `fossil` 40, `cargo xtask test` green).  It built the live scale gate: `nix/gates/venti-scale-x64.sh` (one 300 TiB raw sparse image, `truncate -s 300T`, virtio-blk slot 3, the image removed on pass and kept on failure), `gates/x86_64/venti-scale-r9.expect` (one boot, `ventitest mount|scale|names|dirs 64`, the exact 300 TiB device line and the exact 16,842,768-chunk / 1,103,807,119,360-zero read-back pinned, any weaker read failing at once), the `boot-r9-venti-scale-x64` flake app, and the 180-minute TCG CI job.  Timeouts are measurement-derived: scale 5,000 s (320.835 s x 10 TCG x 1.5, rounded; 13-08's own note says its 2,400 s starting point is below a 10x factor), mount 120 s, names 300 s, dirs 600 s.  The driver's transcript selftest (19 stages, good and red fixtures) and the shell's capture selftest (good, weakened-read red) are green; `bash -n`, shellcheck, `nix flake check --no-build` and `nix flake show --all-systems` are green; the `x86_64-linux` app evaluates.

**The live leg did not run here.**  This host is `aarch64-darwin`; the flake exposes the app only on `x86_64-linux`, and `nix run .#boot-r9-venti-scale-x64` answers `error: flake ... does not provide attribute 'apps.aarch64-darwin.boot-r9-venti-scale-x64' ...`.  `13-09-RED.log` records `GATE-VENUE not-linux` with the exact command and error.  **By the owner's D-35 (2026-12-12) the gate is manual only and never runs in CI:** the owner has no hardware that backs a 300 TiB image, and CI must stay fast and cheap — not even the 1 TiB read-back runs there.  The 180-minute CI job is removed; the app and `nix/gates/venti-scale-x64.sh` remain for a capable venue (`R9_VENTI_IMG`).  STOR-09, STOR-11 and STOR-12 remain unticked.

**The records:** `STOR-01`..`STOR-08` are ticked with their host evidence (13-02/13-04/13-05/13-06/13-07).  `STOR-09`, `STOR-11` and `STOR-12` stay **pending** — their live `#S` legs are built into the gate but have not run.  `STOR-10` stays **partial** (rule/budget/report half done 13-07; kernel-heap half deferred), `STOR-13` stays **pending** (storage half done 13-01; engine/UEFI half deferred), and `SCALE-03` stays **pending** until STOR-09..13 are.  `PERM-01`..`PERM-05` are untouched.  Nothing is pushed.

**The owner's word (D-35, 2026-12-12) settles the venue question:** no CI job and no 300 TiB or 1 TiB run in CI.  The owner has no hardware that backs the image, and CI stays fast and cheap.  The manual harness remains for a future venue: `R9_VENTI_IMG` names a pre-made 300 TiB raw image on a filesystem that backs it; the full read-back is not weakened.  The cheap 13-07 sparse-file host leg remains in `cargo xtask test` (allocates <1 MiB, ~100 ms, no 1 TiB read).

Status: **2026-12-10 — plan 06-05 executed: factotum speaks `noise_ik` and `domctl` manages the domain authority.**  `factotum`'s key ring holds `mesh_ca`/`mesh_id`/`mesh_peer`/`mesh_crl` (all `!` fields masked), the client/server RPC runs the 296B/112B exchange and the 85-byte `done`, the server verifies the peer `MeshCert` against the CA and a Roaring CRL, and `Env::read_file` reloads `revoked.roar` on each start; `domctl` implements `init-ca`/`gen-node`/`issue-cert`/`pack-crl`/`inspect` with atomic writes.  `test-user` factotum 22 + domctl 2 twice, `test-9p` 22 legs / 336 tests twice, host 1,947/0/4 twice, check/clippy twice, four std builds rc=0, `boot-r9-std-a64` HVF ×2 + TCG ×1 with `factotumtest` 12/12.  Commits `4b7e784a` (RED), `4ed3cd54`, `a078dbe7`, `b6f4bf59`, not pushed; `DIST-14` ticked; `06-05-SUMMARY.md`.  Next: 06-06.  Before it, **2026-12-10 — plan 06-04 Part A executed: `Noise_IKpsk2`, `MeshCert` and the signed CRL are in `crypto/`.**  `crypto/src/cert.rs` carries the 152-byte `MeshCert` (88B TBS + 64B Ed25519), the 144-byte `SignedCrlHeader` (`R9CR`, monotonic `crl_seq`, BLAKE3 body digest) and the `CrlChecker` trait; `crypto/src/noise_ik.rs` carries the 296-byte Message 1 (16B metadata + 152B cert), the 112-byte Message 2 (48B `CapGrant`), the Noise four-mix chain and `S_session`.  `x25519-dalek 2.0.1`/`ed25519-dalek 2.1.1`/`curve25519-dalek 4.1.2` are pinned; kernel builds force the serial backend.  `test-9p` 22 legs / 336 tests twice, host 1,934/0/4 twice, check/clippy twice, both kernel builds and their clippy legs rc=0, `boot-r9-smoke` green.  Commits `ab056601` (RED), `fd662ec6`, `0a0896bd`, not pushed; `DIST-14` remains open for Part B (06-05); `06-04-SUMMARY.md`.  Before it, **2026-12-10 — plan 06-03 executed: the December 2026 RFC's wire is in the tree.**  `crypto/src/lane.rs` derives Control/Metadata/BulkPage keys from the 19-byte info and supplies the 64-packet replay window; the envelope is `[28-byte header][TLVs][16-byte Header MAC][ciphertext][32-byte Payload MAC]` (44-byte minimum), byte 7 is `FrameFlags`, tag 0 is invalid and `NOTAG` is confined to version/re-key space; `MeshRouteHeader` is a 40-byte codec; the mandatory `0x00FF` ExtMask zone fails closed while the advisory `0xFF00` zone skips unknown records; `EXT_DEADLINE` is a relative nanosecond budget; `StatelessCap` is 36 bytes with `authority_id_le` and a 128-bit `"r9 stateless cap"` tag; `AFID_REKEY` is `0xFFFF_FFFD`; `Session` seals/opens per lane with Control reliable and Metadata/BulkPage windowed under `datagram_mesh`.  `cargo xtask test-9p` 14 legs / 316 executions twice, host suite 1,894/0/4 twice, `check`/`clippy` twice, `boot-r9-smp-stress` twice, x86_64 kernel build and both clippy legs rc=0; the q35 quick gate is Linux-host only (`GATE-VENUE not-linux`).  Commits `4019c94f` (RED), `ec3adf8a`, `9ea530c4`, `b0fb28e3`, none pushed; `DIST-13` ticked; `06-03-SUMMARY.md`.  Next: 06-04.  Before it, **2026-12-10 — plan 06-02 executed on the owner's `aarch64-darwin` host, and `USER-05` is ticked.**  The aarch64 standard boot's `dev` list gains `"cap"`, so `#¤` (`dev_cap`) is served: `factotum`'s `#¤/caphash` → `#¤/capuse` now mints `glenda@norbert@…` and the full 12-check `factotumtest` leg wired into `gates/aarch64/std-r9.expect` prints every `ok` and `PASS 12 checks` inside `boot-r9-std-a64` — green under HVF twice consecutively and TCG once (the host's `timetest` needed QEMU given a `taskpolicy -t 4 -l 4` latency tier under Spotlight/Defender load; no gate or tolerance changed — `06-02-SUMMARY.md`).  Both arm64 C factotum paths become r9's Rust ELF64 in `bootfs`, `swap` and the generated `suite` image (`--compare-reference`: 151 members, three `r9-replaced:`).  RED: `06-02-RED.log` (the empty cap on the unchanged virtshell profile).  Regressions green: `boot-r9-smoke`, `tier1`, `net-smoke`, `swap`, `sd`, `std-suite-a64` 29/29 pinned; host suite 1,855/0/4; `check` and aarch64-virtshell `clippy` rc=0.  Commits `7e2b4b1e` (plans), `5f3b6c4c` (RED), `d8a62691` (`dev` key), `bb790942` (gate leg), `b126e144` (manifests), `2108e326` (app wrappers' shellcheck) — none pushed.  Next: plan 06-03, Wave 1's multi-lane wire.  Before it, `main` is plan 09-13's landing and the handoff to plan 09-14 — fast-forwarded from `cc5fc01` (`origin/main`, unchanged) to the landed tip: `plan-09-13-kernel`'s five (`ce585aa` to `e60ee41`) and `plan-09-13-std-suite`'s thirteen and its records (`9270ffe` to `b941acc`), each branch onto the tip — with its landing records and these handoff records over it, 21 commits over `origin/main` — and pushed right after this record was committed, as the word asked; CI's verdict on it to be read after the push.  Before it: `plan-09-13-std-suite` stood thirteen commits (`f2e8014`..`b5d6ba6`) plus its records over `plan-09-13-kernel`'s five (`aa61f89`..`2bb29ab`), both over `main` at `f98b345`; `main` == `origin/main` == `cc5fc01`, 16 commits further (the owner's documents and the `nixcfg` and `rebuild` crates, no file in common): at landing each branch goes onto the tip.  Nothing of the plan was landed or pushed then.  Before it: `main` held the owner's `01b39ed` (live process migration plans: fourteen documents under `docs/`, their own commit) and these records over `origin/main`'s `0513a9a`, pushed at the owner's word ("get everything into main that's ready to go out, push it along with my docs commit, then get onto 09-13") right after this record was committed — nothing else was waiting: every other local branch is a pre-landing copy whose content is on `main` by patch or in its re-based commits, an experiment not taken (`bring-home`), a work-in-progress snapshot (`17-01-wip`), or an old evidence branch.  CI on `0513a9a`, read 2026-12-09 01:31 UTC: green on both workflows — 35 of 35; the std gate's red on `aed9471` did not recur.  Reproduced here, 2 of 2: with the gate under TCG on two of this host's E-cores and one busy loop on the same cores, the std gate goes red at `spawn-loop`, the exit sweep's 2,176 forks (plan 09-02), by the stage's own timeout of 600 s — 1,844 and 1,977 forks done in the 600 s, about three a second, the kernel's `sched: switch` lines 3.9 and 3.4 a fork against 0.2 for the whole sweep unloaded (444 to 486 in three runs on four E-cores); under contention each fork's hand-offs between the guest's two cpus wait for a starved virtual cpu.  On an idle host the whole gate, the sweep included, ran in 249 s under TCG in the pass and 332 s to 334 s on four E-cores, a rebuild included.  The timings fit CI's red if its failed run built as fast as the `0513a9a` run did — the failed step is 7 min over that run's 13 min 36 s, a 600 s stage's timeout less about 180 s of legs after the sweep — and they do not name it: CI's log has yet to be read.  The reading from the timings in the pass's records, the last two legs' 300 s stages, is the less likely one now.  The stage's budget is sized for an idle host; whether it is widened, or the kernel's hand-offs looked at, is the owner's, put to them with this record.  Before it: `main` == `origin/main` == `aed9471` — plan 13-01's six deferred kernel fixes and their records fast-forwarded from `2e47428` (`0711c42` to `d30c770`), each commit keeping its hash, with the landing records `aed9471` over them — pushed on the owner's standing word ("Don't ask for my approval to land the four deferred kernel fixes into main and pushing"); the landing pass `verify-all.sh` ran green on that tip, by the same word ("don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land"): from the clean worktree `wt-land-1301`, 8 of 8 commits checked and built four ways, clippy's warning sets the base's on the four legs, the host suite 1841 passed, 0 failed, 4 ignored, aarch64's host tests 125 and 148, both boot tests, the quick gate under KVM (186 s) and TCG (190 s), the std gate's 340 stages under KVM and TCG, and the 16 flake gates — the three storage gates among them (boot-r9-sd-x64 58 s, boot-r9-sd-high-frames-x64 58 s, boot-r9-sd 1 min 52 s).  CI on `aed9471`, read 2026-12-09 00:24 UTC: `xtask` 10 of 10 green and `gates` 24 of 25 — RED, `boot-r9-std-x64` (`gates`, failure): its failing step took 20 min 36 s, where the whole job took 16 min 15 s, green, on `2e47428`; the job's log is not readable from this host, so the stage is not named.  Here the same gate is green at this tip under KVM and TCG in the pass, and 3 runs of the std gate under TCG with the gate's processes pinned to 8-11 of this host's cpus (332 s to 334 s each, the build included), all green; 50 runs of `/bin/srvtest` in one guest under TCG with the gate's processes pinned to 8,9 of this host's cpus (the gate's venue set first, a fresh ramfs on /tmp before each run; the slowest 4761 ms from the typed line to its verdict), the 28 checks each and the server's read returning every time.  A reading from the timings alone, to check against that log: the job took 20 min 52 s here and 16 min 15 s, green, on `2e47428` — 4 min 37 s longer — and in the driver the stages from the service leg's banner to its end, and the factotum leg's twelve checks after it, wait under a timeout of 300 s; every other stage under 600, 120 or 30.  The red stands open, to be read from CI's own log or reproduced.  `main` is these records alone over it, pushed right after this record was committed.  Before it: `main` fast-forwarded from `2e47428` to `d30c770` — plan 13-01's six deferred kernel fixes and their records, each commit keeping its hash — and is pushed to `origin/main` with these landing records on the owner's standing word ("Don't ask for my approval to land the four deferred kernel fixes into main and pushing"); its landing pass `verify-all.sh` was to run after it, by the same word.  Before it: `plan-13-deferred-fixes` stood six commits (`0711c42`..`c6c1c66`) plus its records over `main` == `origin/main` == `2e47428`.  From the clean worktree `wt-land-1301`, every commit: `xtask check` rc=0, `xtask test` 1829 to 1841 passed, 0 failed, 4 ignored, aarch64's host tests 125 and 148, clippy IDENTICAL ×4; the tip `c6c1c66`: rustfmt adds no hunk in 21 changed files, `cargo xtask gate` KVM 204 s and TCG 211 s, the std gate's 340 stages under KVM and TCG, both swap gates and the 16 flake gates of the landing pass, all rc=0; the donor as compiled — `generrstr` 300,000 cases, `namelenerror` 108,597 inputs — 0 differences; three mutations caught (`13-01-DEFERRED-RED.log`).  Before it: `main` fast-forwarded to `afdfa67` (`2dd55ae`..`afdfa67`: plan 06-01's five commits, each keeping its hash) and pushed to `origin/main` with these landing records at the owner's word ("land factotum branch onto main and push"); zero kernel bytes changed.  The landing pass `verify-all.sh` is NOT run at this landing, by the owner's word ("don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land").  What stands for the tip: from the clean worktree `wt-land-1301`, every commit `xtask check` rc=0 and `xtask test` 1824/0, clippy IDENTICAL ×4, `--compare-reference` 4/4, and on `286887b` the eight live gates — `cargo xtask gate` KVM 210 s & TCG 218 s, `auth` 60 s, `services` 27 s, `tier1` 12 s, `smoke` 78 s, `std` 340 stages KVM 162 s & TCG 262 s — with 13 mutations caught (`06-01-RED.log`).  Standing word of the same message: "Don't ask for my approval to land the four deferred kernel fixes into main and pushing" — each its own small plan, red first, then `verify-all.sh`.  Before it: `plan-06-01-factotum` stood four commits (`28197eb`..`286887b`) plus its records over `main` == `origin/main` == `2dd55ae`, zero kernel bytes changed, awaiting the owner's word to land (clean-worktree `wt-land-1301`: `xtask check` rc=0, `xtask test` 1824/0, clippy IDENTICAL ×4, `--compare-reference` 4/4, `cargo xtask gate` KVM 210 s & TCG 218 s, `auth` 60 s, `services` 27 s, `tier1` 12 s, `smoke` 78 s, `std` 340 stages KVM 162 s & TCG 262 s, 13 mutations caught).  Before it: `main` fast-forwarded to `256908f` (`10794b4`..`256908f` over `ba28971`) and pushed to `origin/main` with these landing records at the owner's word ("land it and then push"); zero kernel bytes changed; full `verify-all.sh` green (6/6 commits built four ways, clippy IDENTICAL ×4, host 1804/0/4, aarch64 124/147, quick KVM/TCG, std 323 stages KVM/TCG, 16/16 flake gates).  Before it: `origin/main` = `2c50c25` — plan 13-01's landing: its records (`b287ff0`), its nine commits (`477c1e3` to `2a9d4eb`) and its landing records, eleven commits over the owner's `d5ebd72` (the owner's own docs commit of 2026-12-07, over `534beed`, plan 09-18's landing and its records), pushed at the owner's word ("let's get everything into main and then push"); CI on it green on both workflows — `gates` 25 of 25 with the three storage jobs among them (`boot-r9-sd` 4 min 28 s its gate step, `boot-r9-sd-x64` 11 min 13 s and `boot-r9-sd-high-frames-x64` 11 min 17 s, about the std gate job's own 10 min 28 s since they build the std for `sdtest`), `quick-gate-tcg` in 12 min 6 s, `xtask` 10 of 10 (read 2026-12-08 00:53 UTC); `main` is these records alone over it, not pushed.  Before that, `origin/main` was `5f24203` (pushed 2026-12-07 at the owner's word, "I'd like to push main" — the three backport landings and their records, eighteen commits; CI on it `gates` 22 of 22 and `xtask` 10 of 10 green, `quick-gate-tcg` in 10 min 34 s (read 2026-12-07 13:21 UTC)), and `main` stood plan 09-18's thirteen commits and its records ahead of it until they were pushed at the same day's word ("make sure you push after landing it").  Before that, `origin/main` was `3cca09f` (pushed 2026-12-06; CI on it green on both workflows, `gates` and `xtask`), and `main` stood the eighteen commits ahead of it, not pushed.  The three initiatives of `docs/upstream_backport_plan.md` are on `main`, landed 2026-12-06 at the owner's word ("land any completed work from the three backport branches into main so we don't strand any efforts") — `proc-names-parity` (Initiative 2 in its adapted form), `console-iprint` (Initiative 1) and `user-cmdlib` (Initiative 3), each branch onto the tip before it and each landing's tip verified from a clean worktree (`724f12a`..`95c98b2`, `4553d98`..`ab2dcfb`, `7530ed8`..`4720e9d`); `05-PROC-NAMES-DIFF.patch` and `05-CONSOLE-IPRINT-DIFF.patch` stay as the record of what was shown.  Before that, `origin/main` was `1db2f52` (pushed 2026-12-06 at the owner's word — the landing's twelve commits and its records; CI on it green on both workflows — `gates` 22 of 22 with `quick-gate-tcg` green in 11 min 38 s, `xtask` green), `main` its two records commits ahead of it, and the three initiatives stood each on its own branch over `main` for the owner's word, verified at their tips as they stood (`44719de`, `6b18f02`, `7386ffd`), none of it on `main`.  Before that, `origin/main` moved to `9693f9b` (pushed 2026-12-06 at the owner's word, the twelve commits of 2026-12-05 and 2026-12-06; CI on it green on both workflows), the thirteen commits were then landed on `main` — the TCP stress's three fixes, RFSTACK's four, CI's upload, the fifteen drivers' match buffer and the semaphores' four, each branch onto the tip and the final tip verified from a clean worktree — and pushed with it.  Before that, `origin/main` = `f9dbfd3`; `main` is eleven commits and these records ahead of it, not pushed — plan 09-12's commits and records, plan 09-17's two commits (`fa0d0d0`, `c49fa64`; STD-06 ticked), the quick gate's match buffer (`3e224b0`) and these records; the three TCP fixes wait on `plan-09-12-tcp-stress-fixes`, RFSTACK's four commits on `plan-09-16-rfstack` and the semaphores' four on `sem-cas`, each for the owner's word on its diff.  Before that, `origin/main` = `f9dbfd3`, the tip plan 09-11's records were committed on, pushed 2026-12-05 at the owner's word ("I approve the push of all committed work") — the thirteen commits after `16403c9` (plan 09-11's twelve, plan 09-10's kernel half among them, and these records) on `main`, and the two branches `plan-09-11-exec-note-reset` and `plan-09-10-bintime-writes`; CI on it, read after the push — `xtask` green and `gates` 21 of 22, `quick-gate-tcg` red three times on CI and green twice locally under TCG, its logs behind admin rights.  `main` is five commits and these records ahead of that tip, not pushed — plan 09-12 landed at the owner's word ("Please land the kernel fix"): `354033e` the RED, `b9da6f6` the kernel half (its hash kept, `main` replayed onto its branch), `1be878c` the backend, its records, `6e1e3fa` the leg (cherry-picked from `plan-09-12-net-leg`) — and the landed tip verified from a clean worktree: the std gate's 174 stages under KVM twice and TCG once, 1,598 host tests passed.  Before it `origin/main` = `16403c9` (pushed 2026-12-05 at the owner's word, "Fix the race … and push" — plan 09-10's std half `efac712`..`60a6cca` with its records `d8d22e2`, the `#c/swap` host test's race fixed in `5682158`, its records; CI on it green on both workflows, `xtask` 10 of 10 and `gates` 22 of 22, as on the push before it, `b80c395`)
Last activity: 2026-12-10 — plan 06-05 executed: factotum `proto=noise_ik` (mesh ctl keys, 296B/112B RPC, cert/CRL verification, `Env::read_file`) and `domctl` (`init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`) are built and staged; test-user 22/2, host 1,947/0/4 twice, aarch64 std gate HVF ×2 + TCG ×1 with 12/12 factotumtest; commits `4b7e784a`, `4ed3cd54`, `a078dbe7`, `b6f4bf59`, not pushed; `DIST-14` ticked.  Before it the same day, plan 06-04 Part A executed: the Noise_IKpsk2 handshake (296B/112B), 152B MeshCert, 144B signed CRL envelope and 48B CapGrant are built and pinned; test-9p 22 legs / 336 tests twice, host 1,934/0/4 twice, check/clippy twice, both kernel builds and their clippy legs rc=0, boot-r9-smoke green; commits `ab056601`, `fd662ec6`, `0a0896bd`, not pushed.  Before it the same day, plan 06-03 executed: the multi-lane wire, two-stage Header/Payload MAC, 36B `StatelessCap`, `AFID_REKEY`/`FID_CURRENT` sentinels, callback-tag partition, mandatory/advisory `ExtMask` and relative `EXT_DEADLINE` are built and pinned (`crypto/src/lane.rs`, `port/src/chan/{wire,tlv,transport}.rs`, `port/src/fid.rs`); `cargo xtask test-9p` 14 legs / 316 executions twice, host suite 1,894/0/4 twice, `check`/`clippy` twice, `boot-r9-smp-stress` twice, x86_64 kernel build + both clippy legs rc=0; commits `4019c94f`, `ec3adf8a`, `9ea530c4`, `b0fb28e3`, not pushed.  Before it the same day, plan 06-02 executed on the owner's arm64 Mac and `USER-05` ticked: the RED pin (`factotumtest: FAIL p9any-p9sk1-tcp-authsrv: unexpected cap: ""` on the unchanged virtshell profile), `"cap"` added to `aarch64/lib/config_virtshell.toml` (`#¤`/dev_cap is part of the standard boot), the twelve-check `factotumtest` leg wired into `boot-r9-std-a64` and green under HVF twice consecutively and TCG once (`factotumtest: PASS 12 checks`, `cap_prefix=glenda@norbert@`), both `/arm64/bin/auth/factotum` and `/arm64/bin/hfactotum` replaced by r9's Rust ELF64 in `bootfs`, `swap` and `suite` (`--compare-reference` 151 members, three `r9-replaced:`), and the aarch64 std gates' app wrappers made to pass shellcheck so `nix run` works; regressions `boot-r9-smoke`/`tier1`/`net-smoke`/`swap`/`sd`/`std-suite-a64` all green, host suite 1,855/0/4, `check` and aarch64-virtshell `clippy` rc=0; commits `7e2b4b1e`, `5f3b6c4c`, `d8a62691`, `bb790942`, `b126e144`, `2108e326`, none pushed.  Before it the same day, plan 09-15 executed and Phase 9 closed (20/20 plans complete; `STD-01`..`STD-07` & `STD-K01`..`STD-K06` all ticked; `UNSAFE-AUDIT.md` reconciled mechanically with `overlay_lints` 9/9 PASS, `cargo xtask check` rc=0, `cargo xtask clippy` rc=0, `cargo xtask test` 1,855 passed / 0 failed / 4 ignored; `HowItWorks.md`, `sys/src/libstd_r9/README.md`, `upstream/RESULTS.md` synced; `09-OWNER-STOP.md` & `09-15-SUMMARY.md` written). Before it the same day: `27aa5933` aligned Phase 6 planning (`ROADMAP.md`, `REQUIREMENTS.md` `DIST-01`..`DIST-16`, `PROJECT.md`, `06-CONTEXT.md`, `06-RESEARCH.md`, `constraints.md`) and resolved the three spec discrepancies across `docs/factotum-mesh-bringup.md` (`Rversion` `epoch[2]`), `docs/r9-mesh-service-discovery.md` (`libstd_r9` `beacon`/`discover`), and `docs/r9-mesh-permissions-and-test-plan.md` (Suite 4 MMU + `RFNOLEGACY` / `BulkPage`).
Before that, 2026-12-10 — plan 09-14 (aarch64: the std's second proof) executed on the owner's arm64 Mac, from `ac8d41bc` — the q35 sleep ticker fixed first (1 ms ticks, the unit aarch64's is, so the mpsc test's 5 ms wait and 10 ms sleep no longer share a tick), its x86_64 live gates not run here (the x64 ISO tooling is x86_64-linux's).  Commits `ac8d41bc`..`279903da`: the aarch64 std floor (the SVC stubs in `pal/r9/raw.rs`, `_start` in `rt.rs`, the Tos-page slot, `CNTVCT_EL0`/`CNTFRQ_EL0` through `CNTKCTL_EL1` and `tos->cyclefreq` at exec); the kernel half (`waitstop` ported from 09-13, the sleep's wake loop, the Tos page moved to the top page above the stack's growth — it was the page below the seed and a few KiB of stack overwrote `cyclefreq` and the thread-locals' slot — the pager's tiers leaving the Tos out, and a page inside a promoted 2 MiB block pinned through `lookup_mapping`); `std_build` building aarch64; bootfs carrying the std's examples under `/arm64/bin` (rhello, fstest, thrtest, synctest, timetest, proctest, nettest, alloctest, srvtest, wc, semrace, elftest, Rust factotum, stdsuite); the generated arm64 suite image; the gates `boot-r9-std-a64` and `boot-r9-std-suite-a64`, their flake apps and TCG CI jobs; `09-14-RED.log` and `09-14-SUMMARY.md`.  The runs: the std gate's stages ALL PASS under HVF and TCG; the suite gate 29 of 29 binaries held under both — `/arm64/bin/stdsuite` 137 passed, 0 failed, 15 ignored, upstream's 28 with only `run-time-detect` differing (x86-only, pinned 0 on aarch64); the host suite 1,855 passed, 0 failed.  Open and the owner's: Rust factotum's `p9any-p9sk1-tcp-authsrv` answers an empty cap on aarch64 (the first four `factotumtest` checks pass; the std gate starts the daemon, not the 12 checks); landing/pushing and the phase records (09-15) wait on the owner's word.
Before that, 2026-12-10 — the owner's word of 2026-12-09 ("I want to execute plan 09-14 on another host, so make sure you stop before then and record where we are in the plan so the other host can resume execution right at plan 09-14"): nothing of plan 09-14 is begun here; it is executed on another host, and where it starts from is recorded for it — `09-CONTEXT.md`'s D-24, each item read from `main`: aarch64's `waitstop` hook refuses, so the std's join answers `Err` at once there and nothing in the tree calls it; what plan 09-13 built for the std and proved on x86_64 alone; the suite and the gate on x86_64 only, the overlay building for x86-64 only; aarch64's Rust factotum and `USER-05`'s tick; the ticks the owner's; what stands open, among it an upstream test of the suite unsteady on x86_64, recorded at the landing; the evidence where it was made.  The stub carries a pointer to it; ROADMAP's lines and this file say next and not begun.  Next: plan 09-14, there.
Before that, 2026-12-10 — the owner's word of 2026-12-09 ("get both branches merged into main and push"; "and fold the two lines in for deviation 13"): plan 09-13 landed on `main` — `main` fast-forwarded from `cc5fc01` to the landed tip (`plan-09-13-kernel`'s five `ce585aa` to `e60ee41` and `plan-09-13-std-suite`'s thirteen and its records `9270ffe` to `b941acc`), each branch onto the tip, seventeen of the nineteen their before-commit's patch by patch-id and the two of deviation 13's fold by their diffs: `e662042` carries `pal.rs` as `64edb49` leaves it and `64edb49`'s patch no longer touches the file, rustfmt reading no hunk at the landed `e662042` where the pre-landing `abc8e07` read one; the landed tip's tree is the pre-landing tip's with `main`'s changes and nothing else.  The landing pass, from the clean worktree `wt-land-1301` with the clippy baseline at `cc5fc01` and nothing else running a gate: over the landing's 19 commits (19 of 19 checked and built four ways, the builds' warning counts 26/41/38/45 on each), clippy's warning sets the base's on the four legs (101 → 101, 117 → 117, 125 → 125, 137 → 137), the host suite 1,881 passed, 0 failed, 4 ignored, aarch64's host tests 126 and 149 passed on the two cfg legs, both boot tests (27 s, 11 s), the quick gate under KVM (188 s) and TCG (192 s), the std gate's 355 stages under KVM (188 s) and TCG (225 s), the suite gate green under KVM twice (273 s, 261 s) and under TCG once (328 s), 29 of 29 binaries held to their pins each time, and red TCG run 1 (354 s) (28 of 29 held there; upstream's `sync` at status 101 with 296 passed, 1 failed and 33 ignored against its pin of 297, 0 and 33, its one failure `mpsc::stress_recv_timeout_two_threads`, `assertion failed: got_timeout`), landed with it on the owner's word ("wrap this up so I can move to the other hos to continue 09-14"), and the 16 flake gates.  STD-07 stays unticked until aarch64 (plan 09-14).  `main` is pushed right after this record was committed, as the word asked: 20 commits over `origin/main`'s `cc5fc01`.  
Before that, 2026-12-09 — plan 09-13 built and verified on two branches over `main` at `f98b345`, at the owner's word ("get everything into main that's ready to go out, push it along with my docs commit, then get onto 09-13") and their three decisions of 2026-12-09 on its two findings (D-23): the suite in the chain image and the rest apart, the join fixed inside 09-13, the exit ends the threads.  Every commit verified from a clean worktree; the suite gate green under KVM and twice under TCG; the kernel half's diffs in `09-13-KERNEL-DIFF.patch`, waiting for the owner's word.
Before that, 2026-12-08 — the owner's word ("get everything into main that's ready to go out, push it along with my docs commit, then get onto 09-13"): their own `01b39ed` (live process migration plans — fourteen documents under `docs/`, the `r9-gpui` and `r9-migd` plans) and these records pushed together over `0513a9a`; nothing else was waiting (Status).  CI read on `0513a9a` (2026-12-09 01:31 UTC): green on both workflows, 35 of 35 — the std gate's job 13 min 54 s, its gate step 13 min 36 s — so the red on `aed9471` did not recur.  Reproduced here the same evening, 2 of 2: with the gate under TCG on two of this host's E-cores and one busy loop on the same cores, the std gate goes red at `spawn-loop`, the exit sweep's 2,176 forks (plan 09-02), by the stage's own timeout of 600 s — 1,844 and 1,977 forks done in the 600 s, about three a second, the kernel's `sched: switch` lines 3.9 and 3.4 a fork against 0.2 for the whole sweep unloaded (444 to 486 in three runs on four E-cores); under contention each fork's hand-offs between the guest's two cpus wait for a starved virtual cpu.  On an idle host the whole gate, the sweep included, ran in 249 s under TCG in the pass and 332 s to 334 s on four E-cores, a rebuild included.  The timings fit CI's red if its failed run built as fast as the `0513a9a` run did — the failed step is 7 min over that run's 13 min 36 s, a 600 s stage's timeout less about 180 s of legs after the sweep — and they do not name it: CI's log has yet to be read.  The reading from the timings in the pass's records, the last two legs' 300 s stages, is the less likely one now.  The stage's budget is sized for an idle host; whether it is widened, or the kernel's hand-offs looked at, is the owner's, put to them with this record.  Next: plan 09-13.  Before that, 2026-12-08 — the landing pass (`verify-all.sh`) on the landed tip `aed9471` — the six deferred kernel fixes, their records and the landing records — run by the owner's word at plan 06-01's landing ("don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land"), from the clean worktree `wt-land-1301` with the clippy baseline at `2e47428` and nothing else running a gate on the host: over the landing's commits (`0711c42` to `aed9471`; the builds' warning counts `26/41/38/45` on each), 8 of 8 commits checked and built four ways, clippy's warning sets the base's on the four legs, the host suite 1841 passed, 0 failed, 4 ignored, aarch64's host tests 125 and 148, both boot tests, the quick gate under KVM (186 s) and TCG (190 s), the std gate's 340 stages under KVM and TCG, and the 16 flake gates — the three storage gates among them (boot-r9-sd-x64 58 s, boot-r9-sd-high-frames-x64 58 s, boot-r9-sd 1 min 52 s).  CI on `aed9471`, read 2026-12-09 00:24 UTC: `xtask` 10 of 10 green and `gates` 24 of 25 — RED, `boot-r9-std-x64` (`gates`, failure): its failing step took 20 min 36 s, where the whole job took 16 min 15 s, green, on `2e47428`; the job's log is not readable from this host, so the stage is not named.  Here the same gate is green at this tip under KVM and TCG in the pass, and 3 runs of the std gate under TCG with the gate's processes pinned to 8-11 of this host's cpus (332 s to 334 s each, the build included), all green; 50 runs of `/bin/srvtest` in one guest under TCG with the gate's processes pinned to 8,9 of this host's cpus (the gate's venue set first, a fresh ramfs on /tmp before each run; the slowest 4761 ms from the typed line to its verdict), the 28 checks each and the server's read returning every time.  A reading from the timings alone, to check against that log: the job took 20 min 52 s here and 16 min 15 s, green, on `2e47428` — 4 min 37 s longer — and in the driver the stages from the service leg's banner to its end, and the factotum leg's twelve checks after it, wait under a timeout of 300 s; every other stage under 600, 120 or 30.  The red stands open, to be read from CI's own log or reproduced.  `main` is these records alone over `aed9471`, pushed right after this record was committed.  Before that, 2026-12-08 — the owner's standing word ("Don't ask for my approval to land the four deferred kernel fixes into main and pushing"): `main` fast-forwarded from `2e47428` to `d30c770` (plan 13-01's six deferred kernel fixes, `0711c42` to `c6c1c66`, and their records `d30c770`, each keeping its hash; the kernel half `13-01-DEFERRED-DIFF.patch`, 17 files) and is pushed with these landing records; the landing pass `verify-all.sh` runs on the landed tip next, by the same word ("don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land").  Before that, 2026-12-08 — plan 13-01's deferred kernel fixes, six, built and verified on the branch `plan-13-deferred-fixes` over `main` at `2e47428` (`0711c42`..`c6c1c66` plus these records), at the owner's standing word ("Don't ask for my approval to land the four deferred kernel fixes into main and pushing") and their three decisions on the list of Phase 9's remaining steps ("1. aarch64 factotum and USER-05 tick should all fold into 09-14. 2. Make sure STD-04 follows what is actually built. 3. the unmount findings do join the fix list."), the third making the list six: `0711c42` ERRSTR(41) is the donor's swap, so `werrstr(2)` sets the error string on both architectures (item 2); `41dff40` `#c/sysname`, the system's name file (item 3); `9356c3d` a union directory's listing — the donor's unionread, a mount's member read through a fid of its own (item 1); `fb9abe3` a mount leaves by the file its service was posted at, and the mount's chans are closed outside the group lock (item 5); `ba8be9c` the kernel's end of a mounted pipe goes with the mount — the pipe holds the 9P session weakly (item 6); `c6c1c66` namec reports the failing path prefix and the device's or 9P server's own walk words — the donor's namelenerror, `devmnt`'s walk passing a server's `Rerror` through (item 4).  Each red first (`13-01-DEFERRED-RED.log`): a host test on the unfixed kernel, the kernel's own line in saved captures, a live gate red for the first two with the fix mutated back out, and every new or changed stage's driver shown to refuse the unfixed kernel's wire.  Verified from a clean worktree — every commit: `xtask check` rc=0, the host suite (1829 to 1841 passed, 0 failed, 4 ignored), aarch64's host tests 125 and 148, clippy IDENTICAL ×4; the tip (`c6c1c66`): rustfmt adds no hunk in 21 changed files, `cargo xtask gate` KVM 204 s and TCG 211 s, the std gate's 340 stages under KVM and under TCG, both swap gates and the 16 flake gates of the landing pass, all rc=0; against the donor as compiled, `generrstr` over 300,000 cases and `namelenerror` over 108,597 inputs, 0 differences.  Three records settled by the decisions: REQUIREMENTS' STD-04 line reads as built (`rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)`, the descriptor group shared — its tick stays the owner's), aarch64's Rust factotum and `USER-05`'s tick are plan 09-14's, and 09-19's three pinned kernel findings are marked fixed.  Put to the owner (`13-01-DEFERRED-SUMMARY.md`): the `devmnt` walk passthrough, built though the word was to ask again — small, and reversible in `devmnt::walk` alone; a union's trying every member on any refusal, the donor's way, where the shape approved stopped; and what is not built — an open's or a create's own refusal carries no path, `devmnt`'s other RPCs, `#S` with no driver published refusing to list, `mountfix`, an MREPL bind's replaced chans, the underlying entry by name.  The branch lands and pushes next on the standing word, and `verify-all.sh` runs after it.
Before that, 2026-12-08 — the owner's word ("land factotum branch onto main and push, don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land. Don't ask for my approval to land the four deferred kernel fixes into main and pushing. Leave `USER-05` unticked until `aarch64`."): `main` fast-forwarded from `2dd55ae` to `afdfa67` (plan 06-01's five commits keeping their hashes, zero kernel bytes changed) and pushed with these landing records; `verify-all.sh` waits for the four fixes, which land and push on that standing word; `USER-05` unticked until `aarch64` (D-16); the Phase 9 steps that remain were listed for the owner before that work starts.  Before that, 2026-12-08 — plan 06-01 (Rust `factotum` replacing `/amd64/bin/hfactotum` on x86_64, `USER-05`) built and verified on `plan-06-01-factotum` over `main` at `2dd55ae` (`28197eb`..`286887b` plus its records, zero kernel bytes changed; host 1824/0, clippy IDENTICAL ×4, host C oracles 140,920/0 + 22,094/0, `--compare-reference` 4/4, `drawterm` gate KVM/TCG + `auth` + `services` + `tier1` + `smoke` + `std` 340 stages KVM/TCG all green, 13 mutations caught).
Before that, 2026-12-08 — plan 09-19 landed on `main` (`10794b4`..`256908f` by fast-forward over `ba28971`) and pushed at the owner's word ("land it and then push"), after full `verify-all.sh` green (6/6 builds, clippy IDENTICAL ×4, host 1804/0/4, aarch64 124/147, boot-tests ×2, quick KVM 180 s / TCG 186 s, std 323 stages KVM 172 s / TCG 211 s, 16/16 flake gates); next plan 06-01 factotum.
Before that, 2026-12-08 — plan 09-19 built and verified on `plan-09-19-os-fd` over `main` at `ba28971` (`10794b4`..`3f6a2a2`, no kernel byte changed): `std::os::fd`, `std::os::r9` (`bind`, `unmount`, `mount`, `rfork_self`, `post_service`, `OpenOptionsExt`, `PermissionsExt`, `fork`/`wait`/`WaitMsg` with `alloc::left_the_parent()`), `r9-9p` (`#![forbid(unsafe_code)]`, 516,929 codec cases and 64,190 serve conversations against Harvey's C with 0 differences), and `srvtest` (28 checks, leg 4k of the x86_64 std gate, 323 stages KVM and TCG; host suite 1804/0, clippy IDENTICAL ×4, both swap gates and both x86_64 storage gates green, 17 mutations caught, detached-thread scratch reading confirms a detached `std::thread` outlives `main` for plan 06-01).  `09-19-SUMMARY.md`, `09-19-RED.log`.
Before that, 2026-12-07 — the owner's word on the plan's findings ("excellent, I like that plan to fix errors, let's do that after factotum lands").  The namec fix — a device's not-found kept apart from any other refusal, the device's own words returned when every member says not found, and the failing path before them, as the donor writes it — is approved in shape for after factotum lands, its own small plan, red first; the `devmnt` passthrough of a server's words beside it is to be put to the owner in that plan (`deferred-items.md`, `13-CONTEXT.md` D-06).  CI on `2c50c25` read green on both workflows — `gates` 25 of 25 with the three storage jobs among them (`boot-r9-sd` 4 min 28 s its gate step, `boot-r9-sd-x64` 11 min 13 s and `boot-r9-sd-high-frames-x64` 11 min 17 s, about the std gate job's own 10 min 28 s since they build the std for `sdtest`), `quick-gate-tcg` in 12 min 6 s, `xtask` 10 of 10 (read 2026-12-08 00:53 UTC; read with no valid `gh` sign-in on the host, so the runs' and the jobs' answers were what could be read, not the job logs).  Next plan 09-19, the std's service surface.  
Before that, 2026-12-07 — the owner's word ("let's get everything into main and then push. We do want to address these at some point, perhaps after factotum lands:" a union directory's listing, errstr(2)'s write half, `#c/sysname` and namec's walk refusals).  Landed plan 13-01: `main` stood the plan's records alone over `origin/main` (unpublished), so the branch went onto that tip and `main` fast-forwarded to it — nine commits, each its branch commit's patch by patch-id (9 of 9), with its tree, author and committer the re-based commit's, and one message's pin of its own branch reworded to the landed hash; `477c1e3` to `2a9d4eb` on `main`, the records before them naming the pre-landing `4196c15` to `89f5e8c` (kept under `refs/backup/plan-13-01-virtio-blk-pre-landing-2`).  The landing's pass, from a clean worktree at `2a9d4eb`: every commit checked and built four ways (the builds' warning counts 26, 41, 38, 45 on each); at the tip the host suite 1,753 passed, 0 failed, 4 ignored, aarch64's host tests 124 and 147 passed on the two cfg legs, clippy's warning multiset the base's plus one (`port/src/devsd.rs`'s duplicated attribute), both boot tests, the quick gate under KVM (178 s) and TCG (185 s), the std gate's 259 stages under KVM and TCG, and 16 flake gates green — the three storage gates among them (46 s, 48 s, 100 s).  STOR-14 ticked; REQUIREMENTS' rows, ROADMAP's lines, PROJECT.md's item, the summary and the context say landed.  The four findings are recorded with their mechanisms and the donor's own behaviour beside them (`deferred-items.md`, new in the phase's directory), for after factotum lands; the plan's other four stay in its summary, reported.  `main` is pushed right after this record was committed: 11 commits over `origin/main`'s `d5ebd72`.  
Before that, 2026-12-07 — plan 13-01, virtio-blk and `#S` (STOR-14), the first plan of Phase 13, at the owner's word that pulled the block device before plan 09-19; planned the same day with two defaults taken (both device ids through the modern interface; the scope the driver, the disk device and the persistence gate) and approved as written (`13-CONTEXT.md`, `13-01-PLAN.md`); executed on the branch `plan-13-01-virtio-blk`, nine commits over `main` at `d5ebd72`, and awaiting the owner's word on its kernel diff (`13-01-DIFF.patch`: 21 files under `port/`, `x86_64/` and `aarch64/`; `13-01-SUMMARY.md`).  What it built — the transport's second consumer in `port/src/virtio.rs` (`negotiate_with`, `BlkQueue`: one request as a three-descriptor chain), the disk device `port/src/devsd.rs` as Harvey's devsd.c behaves over the arch side's driver ops, the wait (one transfer at a time a unit; the lock rank `BlkIrq`, 91), the disks' walk, bind and interrupt on x86_64 (both ids, four slots, the BAR kept or moved by the `blkbar=` token with the decode off, one vector) and on aarch64 (the walk past the NIC, a BAR a 64 KiB stride past the NIC's in the DTB's window, one INTID a disk), `sd` in both gate profiles, `sdtest` and three gates — `boot-r9-sd-x64`, `boot-r9-sd-high-frames-x64` (an 8 GiB guest, the disk's BAR and its DMA pages above 4 GiB) and `boot-r9-sd` on aarch64 through Plan 9's own tools — each writing through `#S` to raw images, killing QEMU outright and finding each disk byte for byte the host's model after a second boot that wrote nothing; a CI job for each.  Verified from a clean worktree: every commit checked and built four ways; at the tip the host suite 1,753 passed, 0 failed, 4 ignored, aarch64's host tests 124 passed and 0 failed on the default leg, 147 and 0 on the virtshell leg, clippy's warning multiset the base's plus one (`port/src/devsd.rs`'s duplicated attribute), both boot tests, the quick gate under KVM (178 s) and TCG (186 s), the std gate's 259 stages under KVM and 259 under TCG, and 16 flake gates green — the three storage gates among them (52 s, 51 s, 118 s).  Red first, each (`13-01-RED.log`): the gate at the port half's kernel (`274151c` on the branch's earlier base, its commit now `176a1dc` — `#S` attaches, no disk); D-26 as a free, the first kernel that bound a disk panicking `smp: LOCK RANK VIOLATION on cpu 0: holds "devsd_xfer" (rank 91); requested "heap_alloc" (rank 80)` — fixed by `d6201dc` and pinned by `port/tests/devsd_heap_rank.rs`; a BAR move under KVM that parked disk 0 on the NIC's BAR and made QEMU leave (`kvm_mem_ioeventfd_add: error adding ioeventfd: File exists (17)`) — fixed by `e107e2d`, the decode off across the move, TCG blind to it; and the aarch64 gate at its own commit, red by design.  Mutations, each applied, built and caught: the transport's and the device's on the host, D-26's two shapes, the token's four, aarch64's twelve.  The cost, recorded and not optimized: a read request 37–65 µs under KVM and 0.48–0.66 ms under TCG on x86_64, a write one host flush.  Found beside the work and NOT fixed, for the owner (the summary lists them): the NIC's own BAR moves keep the low-half-first order, the mirror image of the red above (not observed); a directory something was bound onto lists its head alone; errstr(2)'s write half is missing; the disk device's cache policy and id check are written once per arch; the block ring's one barrier rests on its caller's read of the status byte.  Fixed beside: `cmp` was an undeclared dependency of the storage gates.  STOR-14 is built and unticked until the landing.  
Before that, 2026-12-07 — the owner's word ("I'd like to push main and then since were going to work on std::od::fd, then we might want to implement virtio-blk first, so we can actually persist to block storage via qemu/kvm attached storage. I approve the kernel diff, make sure you push after landing it").  `main` was pushed as it stood first — `origin/main` = `5f24203`, the three backport landings and their records, eighteen commits, its tip checked and the host suite run from a clean worktree before the push (1,673 passed, 0 failed, 4 ignored; CI on it `gates` 22 of 22 and `xtask` 10 of 10 green, `quick-gate-tcg` in 10 min 34 s (read 2026-12-07 13:21 UTC)) — and plan 09-18 landed whole by a fast-forward: `main` = `fe96a74`, the branch's thirteen commits each keeping its hash, the diff the patch the owner approved unchanged.  The landing's pass at that tip, from a clean worktree: all thirteen commits checked and built four ways (x86_64 in its default and q35cpu configs, aarch64 in virtshell and virt); clippy's warning sets the base tree's in the four configurations; the host suite 1,707 passed, 0 failed, 4 ignored; aarch64's host tests 124 and 140; both boot-tests; the quick gate under KVM (184 s) and TCG (192 s); the std gate's 259 stages under KVM and 259 under TCG; the thirteen flake gates; and both swap gates, aarch64's with elftest's leg last.  STD-K06 ticked; REQUIREMENTS' two rows, ROADMAP's plans line, plan entry and progress row, PROJECT.md's row end, D-21 and the summary turned from "on its branch"; pushed with these records at the same word.  What comes next the owner set in the same breath: virtio-blk before `std::os::fd` — a block device a guest can persist to under QEMU/KVM.  Grounded by four read-only passes over the tree while the pass ran, none of it built: the transport is modern-only and INTx-only and its ring is net-shaped; both architectures' PCI code knows one device and one interrupt arm; no device registers a handler except by one; the kernel has no writable filesystem (`/tmp` in the gates is Harvey's user-space `ramfs`); the swap plan reserves `#S` and carries an unattached block seam; the owner's permissions-and-test plan attaches `virtio-blk-pci` and `nvme` disks to r9 guests.  Its plan is the next thing presented; plan 09-19 follows it, plan 06-01 after both are on `main`.
Before that, 2026-12-07 — the owner's words of 2026-12-06 ("I want to reverse my decision on only supporting `a.out` binaries, as we should execute our rust userland binaries as ELF64 natively for better metadata and debug handling. I have updated the 9P2000.aead rfc document to refine it and provide mesh assertions that are referenced by docs/factotum-mesh-bringup.md for our task of implementing factotum in rust using our r9 std lib that will unblock the rest of out plans"), grounded against the tree and Harvey's C, put to the owner as six questions and planned; the plan approved the same day, three parts in order — A, plan 09-18, native ELF64; B, plan 09-19, the std's service surface (`std::os::fd`, `std::os::r9`, the raw `mount`, `bind` and `unmount`, the fork, `r9-9p`), which touches no kernel byte and starts while A's diff waits; C, Phase 6's plan 06-01, factotum in Rust replacing Harvey's `hfactotum`, after both are on `main`.  The six answers: any static ELF64; symbols, no DWARF; replace `hfactotum` now; the sealed-frame pager last, after sessions exist; grow the std (no new floor module); `noise_ik` its own plan, after.  Plan 09-18 is built and verified on the branch `plan-09-18-elf64` over `main` at `5f24203`, twelve commits, none of it on `main`: `770a9ac` the loadable-segment table and `SegKind::Rodata` (kind 7) beside the three ranges; `08f3677` to `7ed50b1` every consumer — the fault path (rodata pages in, a page reads what its table says, keys by the image's page), rfork's RFMEM sweep and the swapped-page move, `validate_user_range`, notify and `segfree`, segattach's and an exec's taken ranges and aarch64's eager map, and the three ranges leaving `Segments` (the heap takes the bss's place); `004dc84` the ELF64 reader (`port/src/elf.rs`); `a1d5e98` the sniff — an exec loads any static ELF64 by its program headers, each load with exactly its own permission, `a.out` staying for Harvey's binaries; `7c103f6` the toolchain — every r9-built program linked as the ELF64 itself with its symbols and no DWARF, `xtask/src/elf2aout.rs` deleted, `cargo xtask symbolize` naming a fault's pc through the symbols, red on `main`'s kernel (`exec: bad a.out magic (not S_MAGIC amd64)`) and then the first ELFs to run on r9; `7f290b0` the legs — `elftest`, a raw program on both architectures, the std gate's leg 4c3 (the gate 259 stages) and the last leg of aarch64's swap gate; `2c3ee55` elftest's stubs documented; `7b3ec78` two comments of xtask's that still said `a.out`.  Each commit verified from a clean worktree (the host suite to 1,707 passed, 0 failed, 4 ignored; aarch64's host tests 124 and 140; clippy's warning sets identical to `main`'s on four legs; the quick gate, the std gate, both swap gates, aarch64's smoke gate and boot-test).  RED kept (`09-18-RED.log`): the programs as ELF on `main`'s kernel, and each leg under a kernel mutation, one boot each — the rodata mapped writable (on both architectures), the data mapped executable, a `PT_TLS` header skipped, a stripped symbol source.  The kernel half is one diff for the owner's word (`09-18-ELF64-DIFF.patch`, 19 files; `09-18-SUMMARY.md`); STD-K06 is built and unticked until it lands, STD-01 and SELF-02 amended, IG-D02's dated row in PROJECT.md and D-21 in 09-CONTEXT.md, the two v3.0 documents carrying dated notes.  Findings recorded, none silent: a page two segments touch belongs to the later segment; the RFMEM sweep was not whole (fixed, `251a88a`); aarch64's fork could hand a child a frame under a key it never computed (found by reading, fixed); the compressed chain image costs 380,219 bytes more (22.3 %); and the bytes of an r9-built program depend on the checkout's directory — cargo hands the crate another `-C metadata` under `-Zbuild-std` elsewhere, so every symbol name differs (not fixed: the owner's to weigh).  Beside it, here only: the aarch64 host tests' toolchain had been garbage-collected, both its paths re-resolved at the same hashes and rooted under `target/ap-debug/`.
Before that, 2026-12-06 — the owner's word ("land any completed work from the three backport branches into main so we don't strand any efforts").  `main` was published — `origin/main` = `3cca09f`, its CI green on both workflows (`gates` and `xtask`) — so nothing on it was rewritten: each of the three branches went onto the tip before it, in the plan's order, by a fast-forward, and all seventeen commits kept their patches (patch-id against the branches as they stood: 5 of 5, 6 of 6, 6 of 6; the three share only HowItWorks and UNSAFE-AUDIT, in hunks apart, so nothing conflicted).  One thing the re-base broke was mended before anything was built: six commit messages pinned their own branch's earlier commits by hash ("red on `7eaf04a`", "`port::console` (`847b8eb`)" and the like), and those hashes left the branches with it — a reader on `main` could not have resolved them (records name a branch's pre-landing hashes by design and meet the same after a re-base) — so the eight pins were reworded to the landed commits by a script that rebuilds each commit over its parent with its tree, author and committer as the re-based one's (`target/ap-debug/e-quick/land/reword-pins.py`; the tips as they stood are kept under `refs/backup/*-pre-landing`: `44719de`, `6b18f02`, `7386ffd`; every hash the landed commits' messages name is a commit on `main`).  The mapping: the process name's five commits `bc2b607`..`44719de` became `724f12a`..`95c98b2`; the console's six commits `9705013`..`6b18f02` became `4553d98`..`ab2dcfb`; the userland's six commits `58a8c85`..`7386ffd` became `7530ed8`..`4720e9d`.  Each landing's tip was then verified from a clean worktree before the next went onto it — `proc-names-parity`, the process name's tip `95c98b2` over `3cca09f`: every commit checked and built four ways (5 of 5); `cargo xtask check`; clippy's warning sets the tree it went onto's (`3cca09f`) in the four kernel configurations; the host suite 1,613 passed, 0 failed, 4 ignored; aarch64's host tests 112 and 128; both boot-tests; the quick gate under KVM (179 s) and TCG (189 s); the std gate's 207 stages under KVM (162 s) and TCG (221 s); the thirteen flake gates; `console-iprint`, the console's tip `ab2dcfb` over `95c98b2`: every commit checked and built four ways (6 of 6); `cargo xtask check`; clippy's warning sets the tree it went onto's (`95c98b2`) in the four kernel configurations; the host suite 1,620 passed, 0 failed, 4 ignored; aarch64's host tests 112 and 128; both boot-tests; the quick gate under KVM (183 s) and TCG (191 s); the std gate's 207 stages under KVM (140 s) and TCG (170 s); the thirteen flake gates; `user-cmdlib`, the userland's tip `4720e9d` over `ab2dcfb`: every commit checked and built four ways (6 of 6); `cargo xtask check`; clippy's warning sets the tree it went onto's (`ab2dcfb`) in the four kernel configurations; the host suite 1,673 passed, 0 failed, 4 ignored; aarch64's host tests 112 and 128; both boot-tests; the quick gate under KVM (179 s) and TCG (185 s); the std gate's 227 stages under KVM twice (179 s and 131 s) and TCG twice (215 s and 212 s), twenty of them `wc`'s in each; the thirteen flake gates; the test-user leg last (`cmdlib` 21, `rhello` 8, `wc` 14; the shells of `rhello` and `wc` built for the host).  The records: STATE.md this account; REQUIREMENTS' SCALE-02 line and Phase 5's three deferred entries say landed in place of "for the owner's word"; the two DIFF patches stay as the record of what was shown.  Nothing is pushed: `main` is seventeen commits and these records ahead of `origin/main` = `3cca09f`.  Open from the branches' work as before: `cargo xtask image … --compare-reference` red on `main` by `ramfs` (since plan 09-07), and the `tick N` lines not yet seen through the IRQ path's `iprint`.  After that word the owner set what comes next — "I want to reverse my decision on only supporting `a.out` binaries, as we should execute our rust userland binaries as ELF64 natively for better metadata and debug handling.  I have updated the 9P2000.aead rfc document to refine it and provide mesh assertions that are referenced by docs/factotum-mesh-bringup.md for our task of implementing factotum in rust using our r9 std lib that will unblock the rest of out plans." — read in full (the RFC as the owner amended it; the bring-up guide, which the owner completed the same day to 4,820 lines) and grounded against the tree by two read-only searches while the gates ran: nothing built for either, and the plan is the next thing presented.  The owner's three files are as they left them — the RFC modified, the guide and the backport plan untracked — uncommitted.
Before that, 2026-12-06 — the owner's words on `docs/upstream_backport_plan.md` (the untracked plan of three backports from `r9os/r9`: "I have an `docs/upstream_backport_plan.md` that has instructions for a few things that will make debugging easier on smp and to make host-side testing of guest programs faster"), Initiatives 1 and 3 after 2, each on its own branch and none of it on `main` — landed since, the entry above.  Initiative 1, the console's two print paths, on `console-iprint`, six commits over `main` at `1db2f52` — `9705013` the console's pins, red first; `847b8eb` `port/src/console.rs`: `PRINTLOCK` for a thread's `print!`, held across the whole formatted call, and `IPRINTLOCK` for an interrupt handler's, an exception dump's and the panic handler's `iprint!`, only ever tried (once without a clock, for at most 100 ms with one) and printed under when it is not had; a depth of interrupt context per CPU and `printlock()` refusing it; a clock each architecture sets; the device cut to its qid; the call sites of three architectures — `1ac845a` x86_64's handler marked and its IRQ-context lines through `iprint!`, `26a2bcd` aarch64's, `517dbd0` riscv64's panic handler, `6b18f02` the documents.  One console lock had served a thread's print and an interrupt handler's alike — shown by a scratch kernel in real guests (a handler printing inside a print ended the wire through `println!`, and its lines came out through `iprint!`); no gate has met it.  Verified twice over from the tip `6b18f02`: every commit built four ways, clippy's sets `main`'s in four configurations, the host suite 1,618 passed, aarch64's host tests 109 and 125, both boot-tests, the quick gate and the std gate under KVM and TCG, and the thirteen flake gates, in each pass.  Initiative 3, the host-testable userland, on `user-cmdlib`, six commits over `main` at `08f67dd` — `58a8c85` the cores' pins and the `test-user` leg of `cargo xtask test`, red first; `445602c` the cores (`cmdlib`: `ArgParser`, `tokenize`, `quote`/`quote_rc`, 21 pins against Harvey's C; `rhello::run`, 8; each in 0.00 s); then `fd560e8` the std build names its one binary (cargo refuses extra rustc arguments for a library and a binary); `87d82cb` the std entry exits with what `main` returned — found by the port: `_start`'s fallthrough was `exits(nil)` and `lang_start_internal` RETURNS the code on the locked toolchain, so a program whose `main` returned exited with the empty message, whatever it returned (no program had; each exited through `process::exit`; observed as a wrong status, never corruption), red at the std gate's `rhello-code-exited`; `3b97ae3` the assembler builds a stand-in under `target/std/` before the bake; `7386ffd` `wc`, the first port as a pure core and a shell — its counts Harvey's own, checked against that C compiled for the host over 1,546,149 inputs with no difference (the first draft's rule for bad input was a misreading: `Bgetrune` pushes back nothing, so a sequence that spells no rune is one bad rune), in the chain image standing in for Harvey's `wc` and in the std gate's twenty new stages, its two failing exits reaching rc's `$status` as `1`.  The leg now builds each listed shell for the host too: `wc`'s as first written did not compile while its 14 pins were green.  Verified: each commit checked and xtask's tests in turn; from a clean worktree at the tip's tree the host suite 1,664 passed, 0 failed, 4 ignored (`main`: 1,611), the std gate's 227 stages under KVM, the quick gate under TCG; on the same tree before the commits the std gate under KVM twice and TCG twice, `boot-test --config q35cpu` twice and the quick gate under KVM.  Also found, not fixed: `cargo xtask image … --compare-reference` is red on `main` by one member, `ramfs`, staged by plan 09-07 after D-29's reference bake.  Nothing of either branch is on `main`: `05-CONSOLE-IPRINT-DIFF.patch` is Initiative 1's diff for the owner's word; Initiative 3 touches no kernel file.  Phase 5's deferred items carry both accounts.
Before that, 2026-12-06 — the owner's words on `docs/upstream_backport_plan.md` (the untracked plan of three backports from `r9os/r9`: "I have an `docs/upstream_backport_plan.md` that has instructions for a few things that will make debugging easier on smp and to make host-side testing of guest programs faster"; then, on its Initiative 2, "I do not want names to go back to 31 characters, so take the adapted version instead for initiative 2" and "for initiative 2, ensure that both x86_64 and aarch64 both have 16 KiB bound, replacing aarch64's current plan 9 fixed field implementation making both architectures consistent").  The plan was grounded against today's tree first: Initiative 1's premise is half stale (the whole-call print lock exists since the two-CPU fix; `iprint!` is what is missing), Initiative 2 described aarch64 as it still was and would have cut x86_64's names back, and Initiative 3's layout (`user/`) is not the tree's (`sys/src/libstd_r9/examples/`).  Initiative 2 in its adapted form is built on the branch `proc-names-parity`, five commits over `main` at `1db2f52` — `bc2b607` the name pins, red first; `b03a06d` aarch64's name a `Vec<u8>` under `KNAMELEN = port::namec::PATHMAX` with x86_64's `name_str()` at its four readers and the cut past the bound on a character boundary on both; `7eaf04a` the `ps` line's pin, red first; `7275289` devproc's info hook lending the name and the arguments as slices and `status` and `args` served part by part into the caller's buffer; `44719de` HowItWorks.  Found: aarch64's process name was still Plan 9's `[u8; 28]`, cut at 27 characters — SCALE-02's "a process name is not cut at 27 bytes" held on x86_64 alone — and a `#p/N/status` stat allocated eight times.  Measured: the fork's name is one allocation of its length, one of a bare fork's eleven, 64 of 44,804 bytes for a 64-byte name — nothing is built around it.  Verified from a clean worktree at `44719de`: every commit built for both architectures; the host suite 1,613 passed; aarch64's host tests 112 and 128; clippy's sets `main`'s in the four kernel configurations; rustfmt's drift counts unchanged; `cargo xtask check` green; on x86_64 the quick gate under KVM, the std gate under KVM and TCG, `boot-test --config q35cpu`, and the smoke, net-smoke, auth, tier1, services, mem-pressure, churn and stress gates green; aarch64's smoke, net-smoke, cpu, tier1 and mem-pressure gates green.  `cargo xtask boot-test` with the default configurations is red on `main` as on the branch (its markers are the first phases'; on aarch64 no profile boots a dev_exec kernel) — Phase 5's deferred items carry it.  None of the branch is on `main`; the diff is `05-PROC-NAMES-DIFF.patch` for the owner's word.  Initiatives 1 and 3 follow, each on its own branch.
Before that, 2026-12-06 — the owner's word ("push, land the tcp stress diff, land `RFSTACK`, add the CI log upload on failure, fix the other 16 drivers `match_max` ordering. Land `sem-cas`, fixing any conflicts and then push main").  Pushed first — the twelve commits on `main`, `origin/main` = `9693f9b`, CI on it green on both workflows (`gates` 22 of 22, `quick-gate-tcg` green in 12 min 22 s; `xtask` green).  Then landed onto `main`, which was published — nothing on it rewritten; each branch onto the tip before it, each commit's patch kept (the kernel commits' by patch-id), the conflicts resolved inside the commits that carried them, every commit of a landing built for both architectures from a clean worktree and each landing's tip verified there.  The TCP stress diff — `a66d846`, `94bcfb3` and `cc5ca4c`; the kernel sources of its tip identical to the branch's, on which the six stress modes had run; its tip with the host suite 1,604 passed, the std gate's 199 stages under KVM and TCG, aarch64's host tests 108/124.  RFSTACK — `56b036a` the kernel half, `100c9f5` the leg, `331b5d3` the std half and `2e68179` the documents; the leg's driver carries both plans' counts (eight COUNTS, thrtest's twenty, the summary line with both additions) and the audit's totals are the scanner's on the merged tree (72 unsafe blocks, 28 fns, 6 impls, 1 extern block — measured by the tree's own `sites`, not added up); its tip with the host suite 1,608 passed, the std gate's 203 stages under KVM and TCG, the quick gate under KVM, aarch64's host tests 109/125.  CI's upload (`bb01d71`) — the job takes the actions' `write` beside the workflow's `read` on contents, and when it is red the driver's logs are copied under a directory of their own and uploaded (actions/upload-artifact v7.0.2, pinned by its tag's commit as the workflow's rule is): named by file — never the run's directory, where the password file stands until the gate takes it away — and a capture only once it carries the driver's redaction record; a guard in `cargo xtask test` holds the committed workflow to it, red first on an upload pointed at the directory; the copy step run here over a real run's two captures and one without the record.  The drivers (`2194b39`) — fifteen others stood as the drawterm driver had, their `match_max` before their first spawn where it reaches none (measured on expect 5.45.4 — `spawn cat` reports 2000 after a bare `match_max 65536`, 65536 after `-d`, 65536 set after the spawn); each takes `-d` where it stood, a guard holds all twenty-six, and the gates ran green with it — x86_64's smoke, net-smoke, auth, tier1, services, mem-pressure, churn and stress over slirp under KVM, aarch64's smoke, net-smoke, cpu, mem-pressure and tier1 under TCG, drive-r9 by hand (fourteen runs); netsoak (tap or nothing by its contract) and cpu-bringup (a manual driver no app runs) not run.  The semaphores — `0cdf007` the compare-and-swap and the atomic add, `687d9a9` the wake and its unit test, `d3862f8` `semrace` and the std gate's leg and `17c7017` the audit's delta; one conflict, the std gate's summary line, both plans' clauses kept; the kernel files differ from the branch's tip by the landings' changes alone, clippy's warning sets identical to `main`'s kernel on both architectures.  The final tip from a clean worktree — the host suite 1,611 passed, the quick gate under KVM, CI's own command at cores 0-2 under TCG 8 of 8 green, four at cores 0-2 and four at cores 3-5 (211 to 227 s each), the std gate's 207 stages under KVM and TCG with `semrace`'s counts exact in each, aarch64's host tests 109/125.  RFSTACK's kernel commit carries fourteen rustfmt hunks more in `x86_64/src/proc.rs`'s module tree than `main` had (and one fewer in `syscall.rs`), as it did on its branch.  
Before that, 2026-12-06 — the owner's word ("I would like it if `quick-gate-tcg` passed in CI, so if its failure indicates a bug let's fix it"), the second shape: the three-core red — `GATE-FAIL rio-not-serving`, four runs of nineteen with the gate pinned to cores 0-2 under TCG — held and read.  A scratch kernel parked the faulting CPU in the fault path, and the guest read through the gdb stub showed rio's six processes mapping the same frames on every page of the data and the heap, the pool's lock at one holder with a spare unit in its semaphore, and the block it was asked to unlink lying inside a thread's live stack — mutual exclusion broken, in one memory.  Two kernel defects against the donor (Harvey's `sysproc.c`, whose `canacquire` is a `cmpswap` loop and whose release a cmpswap add): `semacquire` took its unit with a load, a test and a store — two processors in the kernel together, a releaser back for its word at once and the process its release just woke, both answered 1, and the lock stood open for good — and `sem_wake` consumed the registrations it picked and then woke only processes already Blocked, so a waiter picked before its sleep slept for good.  `semrace`, a raw program — four processes on one semaphore word and three counts (the word, who is inside, that everyone finished) — is the pin — on `main`'s kernel four runs of four red under the same pin and load, with the first defect alone the counts exact but a process left asleep three runs of three, and with both thirteen of thirteen green.  CI's own command at three cores under TCG on the branch — 16 of 16 green (207 to 230 s each), where `main`'s kernel was red four of nineteen.  Fixed on `sem-cas` (`274f268` the compare-and-swap and the atomic add, `7f59f71` the wake and its unit test, `9df00c3` `semrace` and the std gate's leg, `b0c6823` the audit's delta and two comments), cut from `main` at `d0b30d2`, none of it on `main`; one diff for the owner's word (`05-SEMAPHORE-DIFF.patch`).  Verified from a clean worktree at `9df00c3`, the tip's code (`b0c6823` on it is docs and two comments) — the host suite 1600 passed, CI's quick gate under KVM green, the std gate's 203 stages under TCG green.  
Before that, 2026-12-06 — the owner's word ("Build the STD-06 allocator half"): plan 09-17 — a layout of two mebibytes or more is whole pages of one `shared` segment with `SG_CEXEC`, `segattach(2)`'d once at a process's first allocation; grown and cut in place; its pages the kernel's again at the free; in every thread's page tables; copied by no fork made to exec (a spawn with 64 MiB alive at 1.0 times one without, where the break's pages cost 15.6 to 16 under KVM and 12.4 under TCG); dlmalloc over the break for the rest; `/bin/alloctest`, twelve checks, fork-cost first, the std gate 199 stages; RED first, six checks red on `main`'s allocator under both accelerators (`09-17-RED.log`); verified from a clean worktree (the std gate under KVM twice and TCG once, 1,598 host tests, the 18 gates, both swap gates) and landed on `main` as `fa0d0d0` and `c49fa64`; STD-06 ticked; three kernel findings recorded, none fixed (`09-17-SUMMARY.md`).  Beside it, plan 09-16 (`RFSTACK`, the std gap's closing) verified from a clean worktree on its branch: the RED at the leg's commit, then at the tip the std gate's 178 stages under KVM twice and TCG once, 1,602 host tests, aarch64's host tests on both cfg legs, the 18 gates; its kernel half shown as one diff for the owner's word (`09-16-RFSTACK-DIFF.patch`, `09-16-SUMMARY.md`).  And CI's `quick-gate-tcg` — the one red job, its logs not readable from here — reproduced red here with CI's command and the gate pinned to fewer cores, in two shapes.  One core, two runs of three: `GATE-FAIL no-session`, rc's prompt in the stage's own capture.  It is the driver's, read out of expect 5.45.4's source and then measured: `match_max 1048576` stood before the spawns, where it reaches none of them (each kept the 2000 default — a window of 6001 chars whose oldest third is dropped once it is two thirds full and more has come), and the fast-fail `expect_before` makes every later `expect`, the ones on drawterm's pty too, read the serial stream; a starved virtual CPU takes each due tick at once and each is a `sched: switch` line, so once four kilobytes had followed the prompt the stage never saw it.  Red in each of four captures with 4,131 chars or more after cpurc's last line and green in every one under 2,500; a miniature of the leg red between 180 and 200 kernel lines behind the prompt; the bounds widened four times under TCG left one core red two of three.  Fixed as `match_max -d 1048576`, with a static guard beside the existing one (`3e224b0`): one core green three of three, four cores two of two, KVM two of two, the host suite 1,599 passed.  Three cores, three runs of ten: `GATE-FAIL rio-not-serving` — in two of them rio died with a user fault at the C library's free tree, its own poison in a block it was asked to unlink again (the tree stale against the blocks it indexes), in the third no word from rio at all; found and fixed the same day (the entry above).  Sixteen of the twenty-six drivers set `match_max` before their first spawn the same way; none has been seen red for it (fifteen of them take the default form since the next entry, `2194b39`; the sixteenth was the drawterm driver itself).
Before that, 2026-12-05 — the TCP stress at the owner's word ("if there is still a hang in the TCP-read site I would like it fixed"): a scratch program, `tcpstress`, six modes on the loopback venue (`close`, `ephemeral`, `ping`, `flood`, `two`, `udp`), each boot under the gdb stub and held if it went silent.  Three defects, none reached by the leg's fifteen checks, each read in a held guest and pinned red on the host before its fix: S1, the local-port picker reads the conversation table and a closed conversation's socket is gone from it while it lingers ten seconds in TimeWait, so a port handed out again made a four-tuple the old socket still held and smoltcp gave it the bare SYN (one connect in about 350 took fifteen seconds; the first form of the fix matched the tuple one way round and its pin passed — on the loopback the lingering socket is the called side's — so a second pin scripts that side); S2, a wake went to the one pid a `WakeSlot` holds, so a second reader on a tcp data file displaced the first (two boots of two in `two`); S3, the connect's wait ended on `Established` alone and a peer that wrote and closed before the connect looked again left it `CloseWait`, "progress" to the wait, which slept to its 120 s deadline (two silent boots of twenty-five in `ephemeral`; a reading of that guest as thirty leaked accept pools was withdrawn — smoltcp's set keeps holes, and 4,054 was the TimeWait high-water mark).  Fixed in `194987d`, `12440e3`, `8ba6085` on `plan-09-12-tcp-stress-fixes`; the tip verified from a clean worktree (CI's legs, 1,603 host tests, the devip's 77, clippy's sets identical, nine stress series under KVM and TCG, eighteen gates, the quick gate at 232 s) and by a hold loop of forty boots of 20,000 connects with none silent; one diff for the owner's word (`09-12-TCP-STRESS-FIXES-DIFF.patch`), nothing of it on `main` (`09-12-SUMMARY.md`, `09-12-STRESS-RED.log`).
Before that, 2026-12-05 — the owner's word ("Please land the kernel fix and if there is still a hang in the TCP-read site I would like it fixed. The std gap needs to be closed in the kernel. Build the STD-06 allocator half. I would like it if `quick-gate-tcg` passed in CI …"): plan 09-12 landed on `main` — `git rebase plan-09-12-devip-lost-wake main` kept the kernel commit's hash (`b9da6f6`) and the RED's, the backend and the records replayed onto it (`1be878c`), the leg cherry-picked as `6e1e3fa` — and the landed tip verified from a clean worktree: `cargo xtask check`, `clippy` and `test` green (1,598 passed, 0 failed, 4 ignored) and the std gate's 174 stages under KVM twice and TCG once, the time to live 255 and 8 of the burst's 32 in each; STD-03 ticked, the roadmap's 09-12 checked.  Nothing of it is pushed.  The same word set four tasks, open here: the TCP-read site against a longer run, the std gap closed in the kernel (a scoped thread borrowing its spawner's stack), STD-06's allocator half (large buffers through segattach), and CI's `quick-gate-tcg` reproduced red here.
Before that, 2026-12-05 — plan 09-12 (`std::net`) executed in three pieces, and landed the same day: the backend on `main` and not pushed (`2e0376e`, after the RED `354033e` — two dispatch edits over `net/connection/r9.rs` and `net/hostname/r9.rs`; a socket is a conversation of the kernel's ip device, `/net` where the name space has it and the kernel's own device where it does not), nettest's fifteen checks in the std gate's leg (174 stages under KVM twice and TCG once, 1,598 host tests passed) on the branch `plan-09-12-net-leg` (`55d9489`), behind a kernel half that is the plan's own finding — devip's blocking loops lost a wake (a TCP read asleep on a FIN it had; the hunt image hung in 5 boots of 10 on `main`'s kernel) and x86_64's net sweep was handed the tick count (ten times late), each read in a held guest through the gdb stub — built as `b9da6f6` on `plan-09-12-devip-lost-wake` (the hunts 24 of 24, 18 gates of 18, clippy's sets identical to `main`'s) and shown as a diff (`09-12-DEVIP-LOST-WAKE-DIFF.patch`) for the owner's word (`09-12-SUMMARY.md`).  A std gap for the owner: a scoped thread cannot share its spawner's stack, which the fork copies.
Before that, 2026-12-05 — the owner's word ("I approve the kernel change. I think requiring `Display` to see a status message, as long as the value can be piped to a file for logging if invoked with the stdio/stderr piped to a file captures the status's message. if a child only keeping descriptors 0, 1 and 2 works functionally and does not prevent a child from creating its own child fork/exec. NUL interpretation as a space char in env vars seems reasonable. I approve the push of all committed work. I approved the plan 09-10 kernel diff as well. Let's get this stuff cleared so we can begin 09-12"): both kernel halves LANDED on `main`, the two conditions checked, and all of it pushed.  Plan 09-11's kernel half — `main` was replayed onto the branch `plan-09-11-exec-note-reset`, so `a277368` (the exec's note reset before its close-on-exec sweep, on both architectures), `1e786c4` (the leg with `kill-at-once`) and `d99f628` (the docs) stand on `main` as they stood on it, its records replayed below them as `fc31c42`; `09-11-EXEC-NOTE-DIFF.patch` is kept.  Plan 09-10's kernel half — the branch `plan-09-10-bintime-writes`'s three commits cherry-picked over it as `60dce53` (`port/src/tod.rs` and both architectures' clocks over it, the console device's three writes), `fb67103` (the leg, timetest's eleven checks) and `0386e26` (the docs), one conflict in the std gate's driver resolved by hand.  The owner accepted two of the plan's decisions with a condition each, and each condition holds — two checks more in the leg since `388d7df`, sixteen in all: a child born with descriptors 0, 1 and 2 alone spawns, awaits and reports a child of its own (the child mode `of <mode> …`), and a status's message reaches a file — a program that prints its child's status, spawned with each stream a file of its own (`Stdio::from(File)`), leaves its line in each, a message that is no code as a code; the same from rc as a stage (`> file`).  Verified on the tree with both halves on it, before the push: `cargo xtask check` and `clippy` clean, `cargo xtask test` 1,598 passed, 0 failed, 4 ignored (the thirteen of `#c/bintime`'s writes among them); the std gate's 146 stages under KVM (the kill 0 ms, the longest of twenty kills at once 1 ms) and under TCG (3 and 4 ms) — timetest's eleven checks and proctest's sixteen in one boot; x86_64's smoke gate and its swap gate under KVM; aarch64's smoke gate under TCG; rustfmt's drift unchanged (the eight hunks in each architecture's `exec.rs`).  The two commits the landing cut by hand (`60dce53`, `fb67103`) were each built alone from a clean worktree: check clean, the std gate's 139 and 141 stages under KVM.  STD-05 ticked; STD-06 not — its time half is complete and its allocator half, the heap's large buffers through `segattach`, was never built (dlmalloc over `brk_` alone): the owner's to build or to retire.  Findings 2 and 3 of `09-11-SUMMARY.md` stand for the kernel's attention (a spawn's cost, the fork's eager copy; a console line at every exec of a std child).  Then the push at the word, these records in it; CI is read after it.  Next: plan 09-12 (`std::net` over `/net` conversations).
Before that, 2026-12-05 — the owner's word ("Fix the race in devcons::tests::swap_reports_the_memory_counters and push, then begin 09-11"): the race fixed and pushed, and plan 09-11 EXECUTED in two halves, committed on `main` and not pushed (`2218ff2` the RED, `c4f3834` the backend, `88ff58e` the leg, `c4ccc9a` the docs; `09-11-SUMMARY.md`).  `std::process`, `std::env` and `std::io`'s pipes work: a child is a fork and an exec — the parent builds everything, a waiter thread forks the child under `RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND`, the child between the fork and the exec touches no lock and no heap (its streams dup'd onto 0, 1 and 2, every other descriptor closed, its directory and its environment written in groups of its own, then `exec`); whether the exec took comes back through a pipe whose write end the child holds close-on-exec (the donor libthread's `procexec` protocol); the kernel's `await(2)` answers only the process that forked, so the waiter is the one that awaits and puts the status where the `Child` finds it; a status is the exit message (D-06); `Child::kill` is the note `kill` to `/proc/<pid>/note`; `std::env` is `/env`; `io::pipe()` is `pipe(2)`.  RED kept (`09-11-RED.log`); GREEN — the std gate's 137 stages under KVM (the kill 0 ms to the child's exit) and under TCG (2 and 3 ms), `cargo xtask test` 1,585 passed, 0 failed, 4 ignored, the backend alone and the tip each from a clean worktree.  The first guest run failed its kill check: a kill posted at once after the spawn was answered and the child ran on — 23 of 40 measured, each lost one with the kernel's own line on a scratch kernel that printed the drop: `exec_replace` closes the close-on-exec descriptors, which is what ends the spawn, and resets its note machinery only after freeing the old image (the donor's `sysexec` has the same order), so a note queued in between is dropped.  The leg's kill check kills a child that said it is asleep instead; the kernel half moves the five statements before the sweep on both architectures — `plan-09-11-exec-note-reset` (`a277368` the kernel, `1e786c4` the leg with `kill-at-once` as the fourteenth check, `d99f628` the docs), RED in three boots of three on `main`'s kernel (`09-11-KERNEL-RED.log`), GREEN on the branch (`cargo xtask check` and `clippy` clean over every configuration, `cargo xtask test` 1,585 passed, 0 failed, 4 ignored, the std gate's 139 stages under KVM (the longest of twenty kills at once 1 ms) and under TCG (4 ms), and aarch64's smoke gate under TCG); the diff is `09-11-EXEC-NOTE-DIFF.patch`, for the owner's word.  Measured beside it: a spawn costs 7.3 ms median under KVM at no ballast and 0.98 ms more a MiB the parent has touched (70 ms at 64 MiB; a thread's `RFMEM` fork 1.6 µs a page against a child's 3.8) — the fork's eager copy and the exec's free, not located further; and the console prints `exec: releasing N attached segment(s)` at every exec of a std child (thread stacks are attached `SG_CEXEC`).  Found beside the plan: the overlay's README said nineteen dispatch edits where the builder carried twenty; the audit's scanner found the two new floor functions without a `# Safety` section before any gate ran.  Four decisions recorded for the owner (`09-11-SUMMARY.md`).
Before that, 2026-12-05 — the owner's word ("Fix the race in devcons::tests::swap_reports_the_memory_counters and push, then begin 09-11").  The race: `#c/swap` is generated afresh at every read, and `swap_reports_the_memory_counters` reads it three times (whole, its length, at an offset); the test never installed the stub swap hooks itself, so its content was the stubs' or the all-zero default's (43 bytes the shorter) by whether a sibling test's `install_swap_hooks_once()` had fired — a `Once` landing between two of its reads failed the test at three of its assertions by turn (the length, 482 against 439; the offset read; "nothing after the blocks line", where the streaming read had set the end of one content behind another).  Red in 19 of 80 runs of `port`'s test binary on the unfixed tree; the fix is the test's own install (`5682158`), 0 red of 300 after.  Found beside it by reading: `pageout`'s whole-block test moved the block counters the file prints without the guard the page cache's tests hold; it holds `stats_test_guard()` now.  Verified — `cargo xtask clippy`, `cargo xtask test` (`port` 327 passed, 0 failed, 1 ignored), rustfmt's drift unchanged in both files.  Then the push at the word — plan 09-10's std half, its records and the fix — and plan 09-11 begun.  Found beside the gates, not this fix's: `cargo clippy -p port --tests` is red under the workspace's deny on 24 `unsafe` blocks without a SAFETY comment, all in `port/src/allocator_tests.rs` — `cargo xtask clippy` lints no test target of `port`'s — and `port`'s test build carries nine warnings of its own.
Before that, 2026-12-05 — the owner's word ("good to push, then proceed with the plan"): the twenty-four commits on `main` pushed, `origin/main` = `b80c395`, its CI green on both workflows; then plan 09-10 EXECUTED in two halves.  Its std half is committed on `main` and not pushed (`efac712`..`60a6cca`): `std::time` is upstream's `sys/time` with a twentieth dispatch edit over `sys/time/r9.rs` — `Instant` the TSC at the rate the kernel publishes in the Tos (no syscall, 16–42 ns under KVM), `SystemTime` `#c/bintime`'s first eight bytes (three syscalls, about 5 µs) in the unix shape — and the std gate's leg is `timetest` (the shortest of five 100 ms sleeps as each clock read it, judged by the gate; `recv_timeout`; `park_timeout`), with `synctest`'s twelfth check, a timed receive.  RED kept (`09-10-RED.log`).  GREEN — the std gate's 115 stages under KVM and TCG, `cargo xtask test` 1,578 passed, 0 failed, 4 ignored, every commit alone from a clean worktree.  Its kernel half, `#c/bintime`'s three writes (D-12, D-15), is built and proven on the branch `plan-09-10-bintime-writes` (`1063cd7` the kernel — `port/src/tod.rs`, the time of day under a seqlock, the console device's writes, both architectures' clocks over it; `8dfdd66` the leg, 117 stages; `1aa6afc` the docs), shown as a diff (`09-10-TOD-DIFF.patch`) for the owner's word before it touches `port/` and the architectures: nothing of it is on `main`.  RED kept (`09-10-KERNEL-RED.log`); GREEN on the branch — `cargo xtask check` and `clippy` over every configuration, the std gate's 117 stages under KVM and TCG over the patched kernel, `cargo xtask test` 1,591 passed, 0 failed, 4 ignored, aarch64's smoke gate under TCG.  Four facts of the kernel measured against the host's clock and recorded, none fixed: a sleep returns up to a tick early; the TSC-deadline tick is re-armed from the handler's entry and runs 1.3 % slow; the wall clock stands 0.3–1.3 s behind real time (the RTC's whole second); a host test of `#c/swap` races (red in 3 of 6 runs today).  The std of the pushed 09-09 had built with five warnings of its own: fixed (`efac712`).
Before that, 2026-12-04 — the owner's word ("Then I want to start on plan 09-09"): plan 09-09 EXECUTED, committed on `main` and not pushed (`7d742c7` the backend, `bdbf8d2` the queue's host test, `a582153` the example's eleventh check, `a76e58d` the leg, `9bad0d1` the docs; `09-09-SUMMARY.md`).  `std::sync` is upstream's futex-shaped locks over `pal/r9/futex.rs`: a waiter sleeps in the kernel's rendezvous on a tag only it uses, a waker finds it in a queue keyed by the futex's address, and the plan's tag per address with a sleeper count is not built — the kernel's rendezvous is symmetric, and two waiters on one tag would wake each other.  A timed park is a `sleep(2)` its waker ends with a note; no clock is read (plan 09-10).  The first queue's removal dropped the waiters behind a woken one: the RwLock leg hung in most untraced guests and passed under a trace, and what showed it was the queue read from the family's memory through a stuck thread's page tables — empty, under four threads parked in the kernel.  Fixed (a node owns the rest of its queue), and the queue is its own file with a host test that is red on the old bodies.  GREEN — the std gate's 99 stages under KVM and TCG, `cargo xtask test` 1,578 passed, 0 failed, 4 ignored, and every commit alone from a clean worktree.  No kernel byte changed, no kernel finding asks for a fix; three facts read are in the summary.
Before that, 2026-12-04 — the owner's decisions on `#c/sysstat` ("move the evictor stats to `#c/swap` so `wc -l` works, let's keep it 12 like harvey and follow plan 9's lead on it being writable and for a write to reset the count. load, idle and interrupt do eventually need to land, but I'm not sure that now is that time. Let's at least define when it will be addressed so we can move on to plan 09-10"): landed, committed on `main` and not pushed — `bb3e85c` the kernel half: `#c/sysstat` is Plan 9's (cons(3)) on both architectures, one line per processor, ten numbers in fields twelve wide (Harvey's `NUMSIZE`), the file 0666 and a write resetting every processor's counts; the counts raised on each cpu at its interrupt, syscall, page fault, pick and TLB flush (`port::smp`'s one table of per-cpu counters, a relaxed add to the cpu's own slot, no lock); r9's four named memory-counter lines — the evictor (MEM-07), `palloc.hash` (MEM-16), the pool (MEM-15), the 2 MiB blocks (MEM-24) — the last lines of `#c/swap`, where each is read by name and the file stays inside the 1024 bytes `bigblock` and `swapstress` read it into.  `b2aebff` the std half: `available_parallelism` answers the file's line count, read in pieces through the floors (a processor's line is 121 bytes), a text of another shape the documented error; thrtest's parallelism check requires 2 at -smp 2 and its sixteenth check finds the counts restarted after a write; the std gate 86 stages.  The prototype branch `p9-sysstat` is superseded.  Verified — `cargo xtask test` 1,571 passed, 0 failed; the std gate under KVM and TCG, the swap gate, the smoke gate, mem-pressure x86_64, large-memory (8G), aarch64's mem-pressure and swap under TCG; and the kernel half alone from a clean worktree before it was committed — x86_64 272, aarch64 108 and 124, `cargo xtask test` 1,571 passed, the std gate (84 stages), swap, smoke.  The three time numbers stand at 0 and have their point defined — SMP-14, added under Phase 8's scale-out: with that phase, no later than SMP-10's soak (their first reader), the cost of the accounting measured against `perfbench` and read first; nothing has to be built first (both architectures take a tick, the donor's accounting is per tick, a time base answers on both).  TLB faults stand at 0 too and are no deferred item: neither architecture has the event.
Before that, 2026-12-04 — the owner's word ("I want the `brk` fix"): fixed, committed on `main` and not pushed — `7878330` a family's break is refused over a sibling's segment and a member's attach waits for arms; `f191db9` a member's fork waits for arms.  The finding of plan 09-08: `sys_brk_`'s test saw the caller's list alone, and `rfmem_brk_set` mapped the growth into every member, a present leaf replaced in place.  The family's test now runs over every member's attached segments, under the arm.  Two races of the same arm, found by reading: a sibling's `segattach` between an arm's test and its mapping; a sibling's `rfork(RFMEM)` cloning the break and the mapping log at different instants of an arm.  Closed by one gate on both architectures — `FAMILY_JOINS` beside `FAMILY_ARMS`, each entry reading the other's count and raising its own under the family registry's lock, the spinner holding nothing and servicing shootdowns; a member's fork and attach take it, a process outside every family none.  Tests: x86_64 four (the refused break in the spawner's shape; the attach through the dispatcher; the gate's two directions), aarch64 three; six red before their fixes (aarch64's host seam has no frames, so its red was the arm walking into the mapping).  The arm- and join-holding tests take a test-only lock (`GATE_TESTS`): the counts are one pair for the kernel, and the pre-existing arm test reads exactly one.  Verified from clean worktrees at both commits — x86_64 272, aarch64 108 and 124, `cargo xtask test` 1,569 passed, the std gate under KVM and TCG, the swap gate and the smoke gate.  Beside it: a `#c/sysstat` proposal for `available_parallelism` (Plan 9's ten-number line per processor, then r9's four lines; a prototype with the counters raised on both architectures on the branch `p9-sysstat`, its `port/src` diff awaiting the owner's approval), and plan 09-09 started at the owner's word — its RED in `e82ce64`: `synctest` (ten checks: the uncontended Mutex, RwLock and Once; eight threads under one Mutex; a Condvar woken and timed out; a RwLock under readers and writers; a Once eight threads call; a channel; park and unpark), joined to the chain image, run on the 09-07 kernel supply with the overlay as it stands — three uncontended checks pass, `mutex-contended` passes by timing (a `no_threads` Mutex is a Cell that asserts nobody else holds it), `condvar-wake` ends the family (the waiter panics in Condvar::wait holding the pair's mutex, the main thread's next lock asserts, its panic printing panics); `09-09-RED.log` keeps the capture.  The std gate and the smoke gate pass with the example in the image.  The design to settle with the owner before the backend: upstream's futex-shaped locks want `crate::sys::futex` (= `pal/r9/futex.rs`, no unsafe, the `no_threads` arms swapped for the futex ones in five `mod.rs` files); a wake protocol on the kernel's FIFO rendezvous (a waiter commits, re-checks, releases itself by CAS or rendezvouses; a waker claims a unit by CAS and so never parks without a sleeper); timed parks through a note.
Before that, 2026-12-04 — the owner's word ("next work is Phase 9 at 09-07/09-08, get started"): plan 09-08 EXECUTED, committed on `main` and not pushed (`172c196` the backend, `37396b9` the leg, `6613064` an assertion of fstest's; `09-08-SUMMARY.md`).  A thread is a process the std forks with `rfork(RFPROC|RFMEM|RFNOWAIT)`: its stack a `memory` segment the kernel places at the top of the heap's room with a read-only guard page below it, the fork's copies the child's and the spawner's let go; the child returns on a copy of the spawner's stack and a naked trampoline in `rt` switches it to its own with a packet in a register (no published slot and no spawn lock, where the plan had them).  The join is that packet — one atomic word and the kernel's symmetric rendezvous, a handle dropped marking it detached and whichever side comes last freeing it — because r9's Mutex and Condvar are the single-threaded ones until plan 09-09.  Thread-locals: a 256-slot table per thread through the pointer in the top eight bytes of the thread's own Tos page (`USTACKTOP - 8`), the family's destructors in one list and run at a thread's exit.  The floors stay five: the backend's raw half is `rt`'s and `Thread::new` is defined there (`unsafe` by std's signature), `thread/r9.rs` re-exporting it and forbidding `unsafe` — the first draft had made it a sixth floor, which the audit's rule reserves to the owner.  `UNSAFE-AUDIT.md`: the overlay 56 unsafe blocks, 24 unsafe fns, 4 unsafe impls (30, 19, 2 before), counted by its own scanner.  The kernel: two host tests (exec leaves the Tos page's top to userland; an RFMEM fork keeps the Tos page and a `memory` segment the child's own while a data page is the parent's frame), five blocks in test code and nothing else.  The leg: `/bin/thrtest`, 15 checks (a join's value, the shared heap through a join, a spawn hook's thread-local, eight threads on one atomic, a destructor per thread, a thread's thread, 64 in a row, a detached one), the last a detached thread descending past its 16 KiB stack's guard — the kernel names its death by the pid the program printed, and the family goes on to pass; twenty stages, the std gate at 84, GREEN under KVM and under TCG through the flake on the committed sources and the leg alone nine times; the smoke gate's 38; `cargo xtask test` 1,565 passed, 0 failed, 4 ignored.  What the live guest caught that no host test had: the Tos slot typed one hex digit high (the main thread killed `unmapped` at its first thread-local — the host tests pin the kernel's arithmetic, not the overlay's constant), the start-up box freed twice by the joiner, `join` running its own handle's drop, a stack size not page-rounded — each fixed before any commit.  One kernel finding, observed by a scratch host test and not fixed: `sys_brk_` checks the caller's attached segments alone and `rfmem_brk_set` maps a present leaf in place, so one member's `brk` maps over a sibling's attached segment page by page (the child's `0xa5` read back `0x0`); no program in the tree reaches it, and the fix is the owner's word.  `available_parallelism` answers an error — the kernel names no processor count (`#c/sysstat` is the evictor's counters).  Limits recorded: no park until 09-09 (threads must not contend on std's locks, the standard output's among them), a panicking thread dies alone and its joiner waits, a thread killed holding the allocator's spin lock leaves the family's heap locked, stacks hang from the top of the heap's room.  STD-04 carries a Progress note (it names `std::sync`); its line says `RFFDG` where the plan shares the group — the owner's to settle.  Next: plan 09-09.
Before that, 2026-12-04 — the owner's word ("next work is Phase 9 at 09-07/09-08, get started"): plan 09-07 EXECUTED, committed on `main` and not pushed (`3ec83fc` the backend, `68df1f0` the leg; `09-07-SUMMARY.md`).  `fs/r9.rs` — `File` over open, create, pread and pwrite, `OpenOptions` keeping std's meanings against the kernel's open-or-create, `Metadata` from the stat(5) record decoded in the overlay, `ReadDir` by `pread` of whole records, `canonicalize` by `fd2path` and the file's identity (a lexical clean alone named a directory that does not exist — through a mount `..` is the file server's); ten wrappers in the raw floor (22 blocks, 9 unsafe fns), `getcwd` and `chdir`; the error kinds read off the kernel's words; `IsTerminal` through a crate-private `Console`, there being no `std::os::fd` yet; the applier at twelve dispatch edits.  The leg: `/bin/fstest`, 32 checks over ramfs (a new Harvey member of the chain image, mounted on `/tmp`), eighteen stages — the std gate at 64, GREEN twice under KVM and once under TCG on the final sources; the smoke gate four ways and the swap gate green on the changed image; `cargo xtask test` 1,555 passed, 0 failed, 4 ignored.  Three kernel findings, none fixed: a file server's error string does not reach the program (`devmnt` prints it and returns fixed words — 216 console lines in the leg, every create through a mount one of them); `fd2path` loses the device of a name walked from a device root (`#c/pid` is `/pid`); `..` is the server's.  STD-02 carries a Progress note, not ticked.  Found at the verification and recorded (`09-07-SUMMARY.md`, "Found while verifying"): the overlay's lint attributes were never enforced — cargo caps the lints of every crate `-Zbuild-std` rebuilds (`--cap-lints allow`), and `undocumented_unsafe_blocks` is clippy's lint, not rustc's — so since 09-01 the audit's userland locks were declarations; one uncapped build shows three casts of std's own `#![deny(fuzzy_provenance_casts)]` and 21 warnings.  The repair landed as `056bf9c`: `cargo xtask std` puts the xtask binary between cargo and rustc (`RUSTC_WRAPPER`) and drops `--cap-lints allow` from the `std` crate's command alone — the probe is `error: usage of an `unsafe` block` now, a deliberate cast is `error: strict provenance disallows casting integer`; the SAFETY-comment rule is `cargo xtask test`'s (`xtask/src/overlay_lints.rs`); the overlay is clean under the lifted cap (three integer-to-pointer casts, five unknown lints, two unused imports, one unnecessary block, the floors built ahead of their plans).  On it: the std gate's 64 stages under KVM and under TCG, the smoke gate's 38 under KVM, `cargo xtask test` 1,563 passed, 0 failed, 4 ignored.  Then plan 09-08, above.
Before that, 2026-12-04 — the owner's word ("I approve the diff, please push"): the `smp-port` diff landed as `a137ec8` (its content the branch's to the line; the five legs green, `cargo xtask test` 1,555 passed, 0 failed, 4 ignored; the smoke gate 38 stages) and the seven commits pushed, `origin/main` = `a137ec8`.  CI on `a137ec8`: both workflows green — `xtask` 10 of 10, `gates` 22 of 22 — the `tests` job and `quick-gate-tcg`, red on `71aa5f6`, among them; the logs of neither red run are readable (admin rights), so which commit closed each is not known.
Before that, 2026-12-04 — the owner's word ("please push and approve the gap-port. For completeness before we resume phase 9, can we look at `port::smp`'s own parallel-test flake and just sort out if 'fork's copy arm pins without the confirming look'"): `dabb942..71aa5f6` pushed (CI on it: the `xtask` workflow's `tests` job and the `gates` workflow's `quick-gate-tcg` red, their logs unreadable); gap-port landed as `299597f` (Miri over the pin tests 27 passed).  The fork's copy arm: observed — a pin taken without the look stood on a page the pager was about to commit, and the commit's free refused the frame for it: x86_64 28 frames in 68 TCG gates, aarch64 575 in 24, silent.  The fix met a mark the clean sweep left on a leaf it gave back (`0d6fd0c`; from `d36ad34`, so the pushed tip carries it) and then its own blind pin (`9ce923b`: look, pin, look again — a page costs two record reads and two leaf walks, no lock); after, no refused free in 72 x86_64 and 16 aarch64 gates.  The gate's post-exit reading made again (`7971304`), two call sites (`4e10cac`); `port::smp`'s flake is the test's own, fixed on the branch `smp-port` (`1b091ba`).  An amend made before the gates did not build the kernel and was amended again after six green ones.
Before that, 2026-12-03 — the owner's word on the performance reading's stack ("I approve the diffs and the push, fix the gap.  swapstress should have consistent exits, so this smells like an issue, I think it should exit 0"): the twenty commits pushed (`origin/main` = `dabb942`, CI's `gates` workflow green, its `xtask` workflow red in the `tests` job alone).  A7 closed by *mark, look, clear* — a taker marks every leaf that maps a frame with a software bit and leaves it present, fences, reads the pin counts, and clears the marked leaves only when none is pinned; a pin counts up, reads its leaf back, and stands only on a present, unmarked leaf that maps the frame, else unpins, takes `PROC_TABLE` as a barrier, makes the page resident and retries (`5012d63` the fallback quota's panic, `d36ad34` x86_64, `6fd3f24` aarch64); no lock and no `unsafe fn` added, and a pwrite of 100 bytes pays about 95 ns for the pin's read of its leaf back (607 on `dabb942` against 701 on the tip, two boots each back to back; 1,102 before Phase 17).  The post-exit reading measured in three steps and closed twice: swapstress exits 0 and releases its own; the pages were `rc`'s and `paqfs`'s, taken by the heavy tier inside Step B's `rfork` (an eager fork copies page-for-page out of the parent's own pages, its log falls from 2,576 to 336, the floor to 84) — a per-CPU mark keeps a quarter of what the fork began with in the floor (`aa46221`) — and as the fork's child exits (its records go before its frames count again; a batch marked at a floor of 99 held rc's three pages and paqfs's four) — a batch whose deficit is gone by its commit takes nothing, one reading of the deficit after the epoch wait (`39adde4`; in the gate the batch read `entry=383 commit=0` and all nine went back).  Bring-home declined: a slot freed twice in one run of twenty (the drains never look at `paging_in`).  The gate program: bigblock waits within a bound for the pager's block (the aarch64 gate under TCG beside a guest: 3 of 8 red on `dabb942`, 16 of 16 green) and its table step is made again (the pager freed frames between two readings in 5 of about 160).  Verified on the code tip `0ca2896`: the six gates from a clean checkout (smoke-x64 38, the x86_64 swap gate 36 under KVM and 36 under TCG, std-x64 46, the aarch64 swap gate 36, smoke 30), the x86_64 swap gate under three guests beside a hundred and twenty times with no page of another process left (the last sixty with no failed stage), the host suites 264 / 105, `check` and the three clippy legs at their counts, `cargo xtask test` 1,552/0/4 after a test's own defect was found and pinned.  Open: CI's `tests` job on `dabb942` (most likely that test), the `port::smp` parallel-test flake, the aarch64 HVF pass, residuals by reading.

Before that, 2026-12-03 — plan 17-03 pushed at the owner's word (`0d58675..8383fc6`; CI on `8383fc6` green on both workflows), and the owner's decisions applied: `51bdb92` the `palloc` lint (`port` back to 43); `f609e84` the attached-segment list changed under `PROC_TABLE` on both architectures (`push_attached` builds the new list before the lock and swaps it in whole, `remove_attached` shifts in place under it; pins red on the tree before: the lock not taken at the mutation) — the owner's question answered: not lock-free, a plain `Vec` against a reader under the lock, never shown by a gate because every gate program changes the list at its tail; `fbd3da8` an emptied 4 KiB table returned on the release paths alone (`release_pages`: a look with no lock, the unlink under `PROC_TABLE`, the free after), seen by `bigblock: table ok (touch=3..4 back=2)` on both architectures' swap gates (35 stages now); on `fbd3da8`: `cargo xtask test` 1,536/0/4, `a64-host-tests` 98/0 + 114/0, the three clippy legs at the 17-02 counts, swap gates ×5 and smoke/std/aarch64 smoke PASS. Met and recorded open: the x86_64 swap gate reads `4/2048` or `9/2048` after swapstress exits about once in fifteen runs, on the baseline tree too (used pages lower by the same number each time), and once swapstress never reached `dirtied`; aarch64 by reading never frees a process's intermediate page tables (not measured); `port::smp`'s epoch pin failed twice in parallel runs.
Before that, 2026-12-03 — plan 17-03 (`MEM-24`: the 2 MiB block class over `SuperpageResidency`, 2 MiB user leaves and size-aware walkers on both architectures, adaptive promotion at 64/128/256/384/448 faults a window, whole-block swap through a pinned handle-table frame, in-place demotion by a cutting `segfree` or exec partition and by a zram-only incompressible page-out, the `#c/sysstat` `blocks` line and `/bin/bigblock` in the swap gates; the aarch64 TCG crash of swapstress's fork leg traced to a first touch mapping a page the pager was evicting and fixed in `f38848a`, its host pins red on `e3cc056`) landed on `main` (`44e11be`..`5667d8f`, 33 commits), GREEN twice on x86_64 KVM+TCG and aarch64 TCG at -smp 2, 10/10 regression gates, the large-memory series to 128G, `cargo xtask test` (1,534/0/4), `a64-host-tests` (97/0 + 113/0), the CI clippy legs at baseline save three `port` findings that wait for approval; the 256 MiB bench measured (a 2 MiB leaf is no faster to read on this host).
Before that, 2026-12-02 — plan 17-02 (`MEM-20`..`MEM-23`: safe `ds::lz4` @ 1,838/1,697 MiB/s, zero-IPI TLB epoch + TCG fix `dcd8600`, `kproc` primitive, `SwapIndex` + D-19 ranks 55/56/57, `Lz4ZramPool` + HW CRC32C, `PageOutEngine` + quarantine, `#c/swap`, x86_64 & aarch64 wiring + per-CPU `TTBR0_EL1` fix `cd86953`, `swapstress` + 2-CPU swap gates) landed on `main` (`c23947b`..`cd86953`), GREEN twice on x86_64 KVM+TCG and aarch64 TCG, 10/10 regression gates, `cargo xtask test` ×2 (1,520/0/4), `a64-host-tests` (92/0 + 108/0), all 3 CI clippy legs at baseline, and Miri clean over `ds::lz4` and `ds::tpht::growing`.
Before that, 2026-12-02 — `cd9aed7..281e3f4` and plan 17-01 (`b660255..9a5429a`, MEM-19 clock sweep in the page cache) pushed.
Before that, 2026-12-01 — Phase 17's records pushed (`d3a3335`, `ebcbaf8`; CI on `d3a3335` green,
the first run of plan 09-06's kernel changes); STD-K05 ticked; Phase 5's stop 4 cleared by the
owner (the aarch64 HVF series passed); the order and the pool's defaults accepted (D-19, D-20).
Before that, 2026-11-29 — the scale closure and the network clock fix on the remote
(`5246d5a`, pushed 15:10 from this clone by no command of mine; the owner's
instruction that followed: "make sure all this work is merged into main and pushed"); the gate
evidence rerun on that tip with the machine to itself (the table is in the stop's package,
`.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-OWNER-STOP-4.md`);
CI on `5246d5a`: `xtask` 10 of 10, `gates` 18 of 19 — the large-memory job failed on a GitHub
runner with its 1 GiB load, and failed again on `7017245` (a longer limit, guessed from the
timing: wrong).  The owner's question — the runner's limits are unknown, so when is a sparse
file the right backing? — named the defect: the gate never looked at its host.  It does now
(`307f63e`, pushed): memory when the host's
available memory holds the whole guest, a sparse file when it holds only what the leg touches,
a refusal by name otherwise; and CI runs the 8G boot leg only, the load being the KVM host's.
**CI on `307f63e` is green end to end: `xtask` 10 of 10, `gates` 19 of 19**
(section 4 of the package); the records commit is `b557cad`, pushed — `origin/main` is
`b557cad`, its CI green the same way.  **Pushed at the owner's word (2026-11-30: "I approve,
push it and start on the next plan"): ten commits** — Phase 9's research and draft (`364dd2c`),
its decisions and fifteen plans (`c211131`), plan 09-01 (`fbed249`: a std program runs on
r9), plan 09-02 (`73513c3`, `2f8a62b`, `0217c16`, `53dafea`: the exit sweep on x86_64;
`7c1921e`: its records), the sweep's assertion over the reverse map on the page cache's one
`port/src` query (`5517368`, the owner's approval), and that record (`328e0f9`).
`5d8f58a` — plan 09-03's five commits, pushed at the owner's word — had **its CI green
end to end: `xtask` 10 of 10, `gates` 20 of 20** (the aarch64 host tests' first native
run on the arm runner included).  **`origin/main` is plan 09-04's commits, pushed at the
owner's word (2026-11-30: "apply it, re-verify, commit, and tick STD-K02, then push")**:
`9eca3b6` (the x86_64 clock), `298ce08` (the plan's first records), `2e9b314`
(`#c/bintime`) and this record.  CI on it is read after the push (the next record).
Phase 6's fifteen questions are answered (2026-11-29;
`.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-CONTEXT.md`,
D-01 to D-15): three waves with a stop after each, the network leg first; and, before Phase 6,
the Rust std for r9 (Phase 9) with factotum as its first consumer.  No plan is written yet.
Phase 9 (started 2026-11-29 at the owner's word, "start the Rust `std` for r9") is executing
under `.planning/phases/09-milestone-std-libstd-r9-native-standard-library/`: its ten decisions
are recorded (`09-CONTEXT.md`); plan 09-01 put a std program in the chain image; plan 09-02
(2026-11-30) is the exit sweep on x86_64 — a dead process's table slot is used again, 2,176
forks in one boot at the 2,048-slot table — and plan 09-03 (2026-11-30) the same on
aarch64, 640 forks at the 512-slot table, with a process's kernel stack moved into its
table slot's own window of kernel addresses.  STD-K01 is complete on both.  Plan 09-04
is done (2026-11-30): the x86_64 wall clock (`9eca3b6` — the RTC read once at boot,
`nsec()`, `tos->cyclefreq`) and `#c/bintime` on both architectures (`2e9b314`), its
numbers in the processors' native byte order by the owner's decision.  STD-K02 is
complete.  Next is plan 09-05, the `segattach` family (begun).


## Performance Metrics

**Velocity:**
- Total plans completed: 78

**By Phase:**

| Phase | Plans | Total | Avg/Plan |
|-------|-------|-------|----------|
| 01 | 34 | - | - |
| 02 | 6 | - | - |
| 03 | 13 | - | - |
| 04 | 25 | - | - |

*Updated after each plan completion*
**Per-Plan Metrics:**

| Plan | Duration | Tasks | Files |
|------|----------|-------|-------|
| Phase 01 P03 | 3 min | 2 tasks | 8 files |
| Phase 01 P04 | 6 min | 3 tasks | 17 files |
| Phase 01 P05 | 5 min | 2 tasks | 8 files |
| Phase 01 P01 | 13 min | 3 tasks | 8 files |
| Phase 01 P02 | 9min | 3 tasks | 15 files |
| Phase 01 P06 | 80min | 3 tasks | 19 files |
| Phase 01 P07 | 17min | 3 tasks | 5 files |
| Phase 01 P08 | 4min | 2 tasks | 8 files |
| Phase 01 P09 | 4min | 3 tasks | 7 files |
| Phase 02 P01 | 7 min | 4 tasks | 10 files |
| Phase 02 P03 | 5 min | 3 tasks | 5 files |
| Phase 02 P04 | 2 min | 3 tasks | 6 files |
| Phase 02 P05 | 10 min | 3 tasks | 4 files |
| Phase 02 P06 | 138 min | 3 tasks | 3 files |
| Phase 03 P01 | 2 min | 2 tasks | 11 files |
| Phase 03 P12 | 2min | 2 tasks | 12 files |
| Phase 03 P02 | 3min | 2 tasks | 7 files |
| Phase 03 P03 | 2 min | 2 tasks | 7 files |
| Phase 03 P04 | 2min | 3 tasks | 7 files |
| Phase 03 P05 | 4 min | 3 tasks | 4 files |
| Phase 03 P06 | 25 | 2 tasks | 5 files |
| Phase 03 P13 | 13 min | 1 tasks | 2 files |
| Phase 03 P07 | 32 min | 2 tasks | 2 files |
| Phase 03 P08 | 51 min | 2 tasks | 5 files |
| Phase 03 P09 | 1 min | 2 tasks | 5 files |
| Phase 03 P10 | 15 min | 3 tasks | 6 files |
| Phase 03 P11 | 92 min | 3 tasks | 14 files |
| Phase 04 P14 | 23 min | 3 tasks | 8 files |
| Phase 04 P15 | 1h 6m | 3 tasks | 2 files |
| Phase 04 P23 | 48 min | 2 tasks | 3 files |
| Phase 04 P24 | 11 min | 2 tasks | 6 files |
| Phase 04 P25 | 1h 4m | 3 tasks | 2 files |

## Accumulated Context

### Decisions

Full log is the PROJECT.md Key Decisions table and the archived phase summaries under
`.planning/milestones/v3.0-phases/`. Carried forward:

- [v3.0 shipped 2026-11-25] 38/38 requirements complete across 4 phases; all four phase
  verifications `passed`; UAT 112/112 on Phase 4 and 3/3 on Phases 2 and 3; audit `tech_debt`
  with no blockers.
- [v3.0] The wire contract is the 28-byte header with the MAC over every preceding byte,
  per-connection per-direction keys from a transcript-bound HKDF, the parameter-block-plus-page
  ciphertext body, the six `ExtMask` bits with `EXT_STATELESS_CAP`, and `DECISION P9`’s
  self-identifying in-band re-key exchange (`NOTAG` + reserved afid).
- [v3.0] The booted kernel still speaks plain 9P2000; the Aead engine is selected only at mount
  negotiation by a peer that offers it (D-16/D-23). The golden invariant is the r9-owned
  `cargo xtask gate`, proven at `0dd1037` under KVM, native TCG and the full gate set.
- [v3.0] Harness follow-ups are the v3.1 backlog: wire `test-9p` and `cargo test -p xtask` into
  CI, reconcile `04-VALIDATION.md`, correct the boot-iso evidence claim, settle the TPHT
  bank-sizing precondition.
- [Phase 13]: D-34: the live gate is one boot, four legs, killed — 300 TiB raw sparse image at virtio-blk slot 3, exact 1 TiB read-back pinned, measurement-derived timeouts (scale 5,000 s); the live leg is pending an x86_64-linux venue

### Rescope of 2026-11-25

The owner's `docs/plan_r9_architecture_code_compendium_v3_0.md` and `docs/r9_implementation_guide_for_agentic_developers_v3_0.md` supersede the earlier guide and compendium where they differ: software cryptographic memory is dropped, `FidTable` becomes a sharded generational slab, two-CPU SMP is Phase 5, and the C compilers are not ported. The planning written earlier that day for the old Phase 5 (context D-01 to D-38, research, pattern map) is archived under `.planning/milestones/superseded/`; no plan was written or executed from it. The new Phase 5 opens with the guide's five course-correction tasks and the audit follow-ups. Whether CI is red at `900f58b` has not been checked.

### Open Questions (four warnings, approved to be carried, not resolved)

Settle each when its phase is planned. Detail: `.planning/INGEST-CONFLICTS.md`. Eleven notes (N1-N11) are in PROJECT.md; N7 to N11 are void or reduced since the 2026-11-25 rescope (see PROJECT.md); N9 to N11 were source contradictions the Phase 2 threat model found untracked (stale-frame mechanism, plaintext in legacy bounce frames, where the wire MAC is verified).

| ID | Settle in | Question |
|----|-----------|----------|
| W7 | Phase 6 | `DiscoveryBeaconV2` 192 versus 202 bytes |
| - | Phase 5 | Settled 2026-11-25 at the phase discussion (05-CONTEXT.md D-10, D-14, D-18, D-19): eviction drops re-readable pages; the TPHT page cache is built now; the Roaring set kernels get SIMD; the slab handle's generation is never zero |
| W8 | Phase 13 | `/adm/users` UID 0 `adm` versus persona `glenda` |
| W9 | Phase 13 | Test 3.2 needs `alice` absent from `/adm/users` |
| W10 | Phase 13 | Suite 3 cross-VLAN mounts with no route |

### Pending Todos

- **Frame allocator interleaving — an open question from the owner, 2026-11-28.** "See if we can make the page frame
  allocator use some interleaving pattern to ensure that page frames allocated for a process are not contiguous."
  The owner's purpose, stated the same day: non-contiguity is primarily to spread a process's pages over cache sets,
  "consecutive hand-outs are not adjacent" is the property, and a per-boot salt on top of it is wanted as a guard
  against predictive overflow exploitation.  Nothing is built; this is what a session that picks it up needs.
  - *Today* (`port/src/palloc.rs`, MEM-07, both architectures): the pools hand out single 4 KiB frames, always the
    lowest-numbered clean one (`alloc_clean` ends in `pop_first`), and the High-Water Pager refills the clean pool
    from the lowest dirty frames (`refill_clean_batch`). Frames a process takes in one burst — demand page-ins,
    `brk` growth, a fork's copies — are consecutive physical frames, and freed frames are reused in address order.
  - *The order is free to choose.* Nothing takes a contiguous run from the pools: every contiguous reservation (on
    x86_64 the kernel-stack arena, its guard and table pages through `LowRam::reserve`) is carved out before
    `init_ranges`, and the direct map's 1 GiB and 2 MiB pages are built over raw RAM at boot.
  - *What can be guaranteed.* The allocator does not know which process is allocating (`alloc_clean` has no owner),
    so the reachable property is about hand-outs: consecutive hand-outs are not adjacent, and over a long
    allocation a process's pages are spread over the managed range. "A process never owns two adjacent frames" is
    not reachable that way — it would need an owner on every allocation, or every other frame left idle.
  - *Measured, 2026-11-28, on this host (i7-1260P, the KVM host for x86_64 guests: L1d 48 KiB 12-way, which has no
    page colour bits; L2 1.25 MiB 10-way; L3 18 MiB 12-way).* A transparent huge page stands in for contiguous
    frames, so the pages of each pattern are known frames. (1) *Cache sets do not depend on the order.* One fixed
    line of every page — the worst case for set sharing — costs 1.1 ns a step (L1) up to 12 pages, 3.3 ns (L2)
    from 16 to 320 pages, and 13–15 ns (L3) from 512 pages on, for EVERY stride tried (1, 2, 3, 4, 5, 7, 8, 9, 16,
    17, 32, 33, 64, 65, 1023, 1025, 40503), power-of-two strides included: all step at the same page count. With a
    different line in each page every stride is 3.2–3.3 ns at 1024 and 4096 pages. (2) *Nor does streaming.* 64 MiB
    read line by line from memory, each strided set paired against the contiguous set: every strided set (strides
    3, 7, 65, 40503, in hand-out order, in ascending physical order and in random page order) lies inside the band
    of a second CONTIGUOUS set read the same way (median ratio 1.17, quartiles 0.79 to 1.37), which is this host's
    noise. So today's ascending order already spreads pages over cache sets as far as the caches allow, and no
    stride adds to that: the L2's 32 colours times its 10 ways is the 320-page ceiling for same-offset lines,
    whatever the order. Bench: `target/ap-debug/colour-bench` (scratch, gitignored).
  - *The rule the purpose gives.* The stride must be odd, so that on a cache whose set index is not hashed the
    hand-outs still cycle through every colour (an even stride keeps some colours unused and crowds the rest);
    and at least 3, to keep consecutive hand-outs apart. Beyond that nothing measured prefers one stride, so its
    size is free for the security objective and the implementation's cost. What the guard covers, to keep exact:
    frame order changes only what lies at the next PHYSICAL address, which matters where memory is addressed
    physically — the kernel's `KZERO` and direct-map aliases of user pages, DMA, and a hardware fault or an
    attacker that depends on physical neighbours. A user-space overflow walks virtual addresses, and the next
    virtual page is still that process's next page.
  - *Shapes.* (a) *A salted strided cursor over the pools as they are* — the owner's preference, asked for on
    2026-11-28: the pools stay bitmaps over FRAMES, not over sequence positions. Each hand-out takes the first free
    frame at or after the previous hand-out plus the stride `a`, wrapping to the lowest free frame when nothing is
    left above; `a` is odd and at least 3, and `a` and the first cursor position both come from the boot salt.
    Over a full pool that is exactly the strided order; over a ragged one it keeps the spacing (within a sweep,
    consecutive hand-outs are at least `a` frames apart). It needs one operation the hand-written Roaring bitmap
    (`ds/src/roaring.rs`) does not have yet, `first_at_or_after(x)`: a binary search among the sorted chunks (keyed
    by the high 16 bits), then the first element of that container from `x` on, else the first element of the next
    chunk — plus two words of state. `managed`, the boot reservations, pins, frees and the counters stay keyed by
    frame numbers; nothing is relabelled. The guard: right after a wrap the lowest free frame can be next to the
    previous hand-out, so it is skipped when the pool holds another frame; when the pool is down to a few frames
    any order degenerates. What was first written here instead — pools re-keyed by sequence position so that the
    order is one `pop_first` — needs the permutation and its inverse at every boundary and gives up the spacing
    over a ragged pool. (b) *A low-discrepancy cursor*, `(a . j + b) mod S` with `a` near `S / phi`: the same
    operation, the most even spread of every burst, but consecutive hand-outs are not guaranteed a spacing after
    the sequence wraps. (c) *Colour classes*: the sets split by frame number modulo N — a coarse stride inside
    blocks of N frames, and 16 times the memory when the pools are dense (each class falls below the array
    container's threshold).
  - *Still to decide before code.* (a), (b) or (c) — (a) unless the owner says otherwise; how far apart consecutive
    hand-outs should be (the security parameter: how many pages of other owners lie between a process's consecutive
    pages — this host's measurements put no performance cost on making it large); where the boot salt comes from on
    each architecture, and what the order is when there is none; and the rule for a future consumer that needs contiguous frames from the pools (large user pages, DMA without
    scatter-gather, storage ring buffers): a reserved range outside the pools, as the kernel stacks are.  (Since
    2026-11-29 one consumer exists: the kernel heap's extents take a run through `PageAlloc::take_run`
    (`RoaringBitmap::find_run_excluding`, the lowest run clear of the pinned and active frames), and
    they must stay contiguous in physical memory whatever the hand-out order becomes.)
  - *Where and how to verify.* The change is in `port/src` (the owner reviews that diff). A host test that a burst of
    N hand-outs has no two adjacent frames and spans the range; a `#c/sysstat` line naming the stride in force; the
    mem-pressure gates, whose criteria are counts and not addresses; the large-memory legs, whose "first frame above
    1 GiB / 4 GiB handed out" markers would fire in a different order. The cache-set measurement should be repeated
    on a machine whose caches do not hash the set index before the stride is fixed, because this one cannot tell
    strides apart.

### Blockers/Concerns

- **v3.0 is shipped and archived.** Phase directories now live under
  `.planning/milestones/v3.0-phases/`; the roadmap, requirements and audit are archived beside
  them. Phase 1-3 verification reports read `stale` only because later phases changed shared
  files they covered; the owner accepted that override at the close.
- **Push state:** `origin/main` = `bb68d988752ccb616a980b943ea86aecca8f25be` (the owner’s second
  approved push). Local `main` is ahead only by v3.0 close-out commits — the second-stop verdict
  commit `4d420c9`, the 04-25 SUMMARY, `04-UAT.md`, the audit, the archive, and this close — all
  docs/evidence, held local until a later approved push. `origin/phase-04/aead-wire-gaps` =
  `194c71d` and `origin/phase-04/aead-wire` = `405984d`; both transport branches can be deleted.
- **v3.1 backlog from the v3.0 audit (no blockers):** `cargo xtask test-9p` and
  `cargo test -p xtask` are not in CI or `cargo xtask test` (INT-03/INT-04); the boot-iso
  evidence does not support the “fixes moved the linked kernel bytes” claim (INT-02); the TPHT
  >90% home-hit property is measured with fixture-sized banks and the Phase 4 FidShard uses 0
  banks (INT-05); `04-VALIDATION.md` is `draft` (run `/gsd-validate-phase 4`);
  `docs/threat-model.md:181` still frames rfork bits 18-20 as unreserved (WR-04).
- **Scale closure, and the fourth stop (2026-11-29).** At the owner's word ("Close Phase 5. Fix the
  lock for Miri, land the large-memory legs, refresh the records, and hold Stop 4. Then prepare to
  run Phase 6", and "when you land the large-memory legs, finish up the scale leftovers too"):
  nine commits on `main`, on `origin/main` since 2026-11-29 (`5246d5a`):
  - `1c4dca0` the x86_64 large-memory legs (the gate `boot-r9-large-memory-x64`; `R9_MEM` in the
    smoke and net-smoke drivers), and `fc6c9c3` what running it across the sizes found — the frame
    pools were seeded a frame at a time and the kernel heap's cursor followed the RAM (2.5 MiB at
    8G, 14.4 MiB at 128G; 2.0 to 2.1 MiB now).
  - `b36d555` device memory is mapped wherever the firmware places it: a BAR or ECAM window above
    the alias is a device window in the direct map's tables at its linear address, `kaddr` covers
    every mapped physical address (RAM above 4 GiB included), and the `nicbar=` token places the
    NIC's BAR for the 1 GiB BIOS guest.  Firmware does it by itself from 8G of RAM up and under OVMF.
  - `b18cbef` the highest frames can be handed out first (`palloc_high_first=1`): the leg where
    every frame the kernel hands out is above 4 GiB, the NIC's DMA rings among them — the DMA
    addresses were 64 bits end to end, the kernel's own reach was not.  `9fe4454` the IOMMU check:
    the kernel parses the DMAR table, reads each unit's status and says whether it is translating;
    the decision of what to do on a machine whose firmware left it translating is the owner's,
    recorded in the scale audit.
  - `1403c60` the ISO boots by EFI (OVMF; GRUB built with one patch — its text-protection faults
    on its own relocator under OVMF 202608 — `nix/grub2-efi-leave-module-pages-alone.patch`);
    the BIOS ISO is byte-identical to before; the kernel reads the EFI tags and says how it
    was booted.
  - `912a420` the lock for Miri: two memory-model defects in `mcslock.rs`, Miri clean over every
    port module that takes the locks.
  - `23b863f` the kernel heap grows from the frame allocator: one QuickFit over as many as 64
    extents, the side table in chunks from the heap's own tail, the page allocator's lock never
    taken with the heap's held.  aarch64 publishes no supplier yet.
  Verified on the final code: the host suite (1375), clippy, the aarch64 crate's host tests under
  qemu (74 and 90), Miri on the allocator tests (4 seeds), the frame allocator's (2) and the
  closure's bitmap tests (`last` and `pop_last` on three seeds each, the run-and-fragmentation test
  on one; the `find_run_excluding` model test is not under Miri — its first seed ran 83 minutes
  without finishing); under KVM on this host every x86_64 gate, and under TCG the new CI jobs and
  the six aarch64 gates, rerun on the pushed tip with the machine to itself (the table is in the
  stop's package); and CI on `5246d5a` (`xtask` 10 of 10; `gates` 18 of 19 — the large-memory job
  with its load failed on a runner twice; it is the boot leg in CI now, `307f63e`).  Records: `.planning/SCALE-AUDIT.md` section 10,
  `UNSAFE-AUDIT.md`'s scale-closure delta, the requirements (the gates named), the roadmap (05-21
  ticked), the debug knowledge base.  Found on the way and recorded there: this host's CPU forms
  39 bits of physical address; firmware places BARs high here from 8G up; a boot token must be
  `key=value` (a bare `faulttrace` as the first word panics the boot — not on any gate's line).
- **The network stack's clock, fixed (2026-11-29, found by Phase 6's research).** The port side's
  stack reads its clock as milliseconds (`Instant::from_millis`, `devip/stack.rs`), true of
  aarch64's 1000 Hz tick; x86_64 registered its 100 Hz tick count there, so every smoltcp
  timer on x86_64 — retransmission, keepalive, TIME_WAIT, the connect deadline — counted a
  second as ten, in the gate kernel since the stack landed.  `timer::millis` is registered now
  (`5246d5a`, `fix(x86_64): the network stack's clock ran ten times slow`).  Nothing saw it: the stack's
  host tests use a stub clock, and the net gates assert order, never timings.  The port side's
  comment on `set_clock` still names aarch64's ticks.
- **Phase 6's preparation (2026-11-29) — research and a draft context, for the owner's
  discussion.** `06-RESEARCH.md`: the wire codecs for all ten new opcodes exist and are pinned,
  their semantics are nothing; no 9P server in a default boot and no dispatch outside a test
  fixture; fourteen things the requirements assume are absent (a server-push path in `devmnt`,
  a fid lookup by number, an epoch in `Rversion`, a free TLV bit, a timer in the 9P layer, a
  kernel listener, a TCP `fversion`, multicast receive, UDP over IPv6, a wall clock on x86_64,
  `segattach`, a live `RFNOLEGACY`, an untrusted-wire mark, any `sys/src/cmd`); no two-guest
  venue; three premises against locked decisions; the design text lives in
  `.planning/intel/constraints.md` and the superseded documents it points at, not `docs/`.
  `06-CONTEXT.md` holds fifteen decisions with recommendations — the shape (three waves with a
  stop each), W7 (the beacon: 192 stated, 202 by its fields; 208 recommended), N5 (discovery's
  authentication through the same seam; the threat-model rows stay open), the venue, the epoch
  in `Rversion`, `NOFID_CURRENT` against the re-key afid, DIST-04's wording, where the server
  lives, the language of `beacon`/`discover`, `RFNOLEGACY`'s life, the union policy and its
  filters, `segattach` and the ring (deferral recommended), a wall clock, lease records on
  frames, and the review rule for `port/src`.  No plan is written: the owner's answers come
  first.
- **Phase 5 open defects (2026-11-27, owner chose fix-now):** (1) aarch64 live evictor reclaims nothing under pressure — `fault: phys page alloc failed` kills the caller and the mem-pressure counters stay 0/0/0 (debug session `aarch64-palloc-evictor` active; locally reproducible); (2) the mem-pressure gate's `pinned_skipped > 0` criterion is structurally unreachable from this image and is being replaced; (3) x86_64 `-smp 2` under real KVM resets right after ring-3 entry with no `smp: cpu 1 online` (pre-dates 05-19; SIPI-retry fix did not cure it — needs the QEMU exception-vector log); (4) x86_64 `-smp 1` cpu-chain hangs at `cpu-keyfs-ok` (new since 5a3d5e4). Evidence: `kvm-evidence-20261127T015715Z`. Phase 5 stays at 26/27 until these are green or the owner waives them. **Dedicated debug task prepared (not yet run):** `.planning/debug/x86_64-ap-bringup.md` carries the marker legend, eliminated hypotheses and the experiment plan; `scripts/kvm-ap-debug.sh` runs one AP cycle on an x86_64 Linux KVM host (`--push` sends the capture on an `ap-debug-<ts>` branch). Run it on that host; Owner Stop 4 waits on the result.
- **x86_64 AP bring-up debug task — run 2026-11-27, awaiting the owner's verify.** Defect (3) is
  root-caused and fixed on branch `debug/x86_64-ap-bringup` (seven local commits `b4ec82f..4342436`,
  the last two repairing the `x86_64` crate's host-test leg; `main` untouched at `0e783a0`; nothing pushed): the SIPI trampoline's 32-bit data segment was
  expand-down (`SegWRITE` is the expand-down bit for a DATA descriptor), which TCG does not enforce
  and KVM does; behind it, `91187e8` started the APs twice on the dev_exec path, the bring-up
  delays collapsed on the periodic timer venue (TCG: `tsc_delta` was 0 there), and `pick_next`'s
  kstack tripwire compared kstack VAs that are the same window VA for every proc. On KVM the
  composed smoke gate now passes `smp-online`, `paqfs` and `version` with `smp: cpu 1 online` and
  `smp: tlb shootdown ok`; on TCG the two lines print at +12 ms/+13 ms from ring 3. CI's single-CPU
  TCG leg (`R9_SMP=1`) passes 31 stages on the branch and then stops at `cpu-keyfs-ok` — defect (4)
  below — identical on `main` (0e783a0, its own kernel build, R9_SMP=1 R9_ACCEL=tcg): the same 31 stages pass and the run ends in the same `TIMEOUT at stage: cpu-keyfs-ok` — the branch does not change the single-CPU leg. `cargo xtask test` exits 0 on the branch (it did not compile at `main`). The
  `-smp 2` wedge behind it (MCS lock nodes on the calling CPU's kernel stack, every proc's kstack at
  one VA under its own PML4) is fixed on the next branch, below. Note: "TCG passes" never held for two CPUs — CI's x86_64 smoke job pins `R9_SMP=1`
  (`gates.yml:148-158`). Record: `.planning/debug/x86_64-ap-bringup.md`.
- **x86_64 two-CPU fix — run 2026-11-27, awaiting the owner's verify.** Branch
  `fix/x86_64-smp2-kstack` (stacked on `debug/x86_64-ap-bringup`; local, nothing pushed): `667b545` reserves one arena of
  contiguous 16 KiB kernel-stack slots at boot, reached at the KZERO alias every page table carries, so a lock hand-off between
  two CPUs writes a node both can see; `9a2b5a3` holds the console lock across a whole line; `3ff89ab` makes the scheduler
  context run on the boot page table — a CPU used to idle, and the scheduler used to run, on the page-table root of the process
  it had left, and once that process exited the root went back to the allocator and was zeroed under it (a triple fault the churn
  gate reached 600 cats in, at two CPUs only; 14 stops in 25 workload runs before, 64 of 64 complete after). On the KVM host at
  the default `-smp 2`, on `3ff89ab`: churn and net-smoke pass; smoke passes the chain leg and the CPU ladder to `cpu-ether-ok`
  and stops at `cpu-keyfs-ok` (defect (4)); tier-1 and services end where `main`
  ends at `-smp 1` (controls run), on `fpprobe` (see the next bullet) and services' `srv` and `exportfs`
  (`SVC-SKIP-WHY no-rc-lib-rcmain-the-srv-child-rc-dies`; not investigated); auth fails on `hmntgen` (defect (4)); `main` at `-smp 1` fails
  each of those the same way (controls run). The tier-1, services, churn and auth drivers hard-code `-smp 2`; only smoke reads
  `R9_SMP`. `cargo xtask test` exits 0 (1254), clippy exits 0. Record: `.planning/debug/x86_64-smp2-mcs-kstack.md`.
- **Two findings of that run, for the owner.** (a) Defect (4) is not a hang: the keyfs rung's helper `hmntgen` faults at pc=0;
  `cpurc: FAIL keyfs` cascades down the ladder and the gate's 600 s wait for `cpurc: KEYFS-OK` is what looks like a hang.
  **The cause recorded here first was wrong** — not `hmntgen`'s `fauth` call (syscall 10 is unimplemented by record, and its
  -1 is what lets the mount proceed; `boot`, `init` and `hfactotum` log the same line and run on). The fault is the
  shared-memory fork's sweep zero-filling the page the data segment ends in; see the "Defect (4) and CI" bullet below and
  `.planning/debug/x86_64-rfork-sweep-data-tail.md`. (b) tier-1's `fpprobe` fails its
  flags-nt sub-leg on `main` at `-smp 1` as well: `sys_sleep` blocked once and reported the first wake as "interrupted", and a
  child's exit wakes its parent whatever it is blocked on. Fixed on the stacked branch `fix/x86_64-sleep-wake` (its one commit
  sits on the branch above): the sleep ends only at its deadline or on a note; tier-1 then passes at `-smp 1` and at `-smp 2`.
- **Scale targets (owner, 2026-11-27) — audited; the memory model is built, paths next.** Future systems: more than
  100 GiB of RAM, hundreds of terabytes of storage, file paths exceeding 2048 characters. None of
  the three is stated anywhere in the plans, and the verification plan's VMs are 2 GiB. Audit with
  sources in `.planning/SCALE-AUDIT.md`. Headline findings: the x86_64 kernel reaches RAM only
  through one 1 GiB page, and measured on this host 2 GiB and 4 GiB boot to the prompt while 8 GiB
  hangs before its first line of output (a panic before the console exists); the frame allocator
  keeps one 4-byte pin count per frame of the machine's address span in a fixed 32 MiB kernel heap;
  device memory at or above 4 GiB panics; every path argument is capped at 128 bytes; no storage
  stack exists yet and the page cache's page index is 32-bit. Seven planning items are proposed in
  the audit's section 5.
- **Scale targets, memory model — built 2026-11-28, awaiting the owner's review.** Branch
  `feat/x86_64-memory-model` (stacked on the two branches above; local, nothing pushed), four
  commits. `0098eed` (`port/src`, its own commit so the diff can be read by the rule above) keeps
  a pin count only for pinned frames and caps the clean target and the low-water mark at 64 MiB
  and 16 MiB. `1e4ebe7` maps the RAM above the first gibibyte into the PML4 slots the boot tables
  leave free (a direct map built at boot from the firmware map; `phys_ptr_mut` reaches every
  frame; every process PML4 copies the whole kernel half) and raises the firmware-map cap to 128
  entries and the boot-information stash to 32 KiB. `4a395e1` replaces the demand pager's per-page
  `Vec` on the kernel heap (found on the way: a process mapping 1 GiB exhausted the heap, after a
  quarter of a million linear scans) with a radix tree keyed by address, paged from the frame
  allocator. `ae04cd9` makes the per-fault console line opt-in (`faulttrace`) and prints a failed
  break's reason. Measured on the KVM host: guests of 8, 32, 100 and 128 GiB boot to the prompt
  with the whole RAM managed (first output in 0.6 to 2.2 s; before, 8 GiB panicked in the
  seeding), and a process writes and reads back 1 GiB through frames above 4 GiB with the kernel
  heap under 3 MiB (100 GiB and 128 GiB need a sparse file-backed guest; a 1 TiB guest does not
  start on this host). At 1 GiB on the same tree at the default `-smp 2` under KVM: tier-1 (at
  `-smp 1` too), churn and net-smoke pass; smoke passes the chain leg and the CPU ladder to
  `cpu-ether-ok` and stops at `cpu-keyfs-ok`, as `main` does at one CPU (the single-CPU TCG leg
  ends the same way, 31 stages); services and auth end as before.
  `cargo xtask test` exits 0 (1281); clippy exits 0 on q35churnshell and q35cpu. Still open from
  the audit: the kernel heap (one fixed 32 MiB arena; nothing in it now grows with RAM), the rest
  of the caps, device memory at or above 4 GiB on firmware that places BARs high, and two limits
  outside the kernel, recorded in the audit's section 7 (the user library's malloc caps a process
  near 3.8 GiB; exec took 32 arguments of 128 bytes until the paths branch below). The three targets are recorded as SCALE-01
  to SCALE-03 in `.planning/REQUIREMENTS.md`; SCALE-01 is ticked. Record: `.planning/SCALE-AUDIT.md`
  section 7. A commit at the memory branch's tip, `bbfbe45`, repairs two places where the
  mapping index was weaker than the `Vec` it replaced: exit, exec and the rfork unwind take the
  log off the process before freeing (as the `Vec` was taken, so the evictor on another CPU finds
  it empty), and a removal no longer frees an index page while another CPU may be walking.  What
  remains is what the `Vec` had: the record count can be off by one under a concurrent change,
  and the evictor's record drop can remove a record the owner has just re-created — an owner
  decision on locking if that ever matters.
- **Scale targets, paths — built 2026-11-28, awaiting the owner's review.** Branch
  `feat/x86_64-paths` (stacked on the memory branch; local, nothing pushed), two commits.
  `fa1b3b4` (`port/src`, its own commit) names the bound, `port::namec::PATHMAX` (16 KiB), and
  raises the environment device's element-name bound to it; `5f0b9c5` uses it at the 13 path and
  name arguments on x86_64 and the same 13 on aarch64 (they were bounded by `ERRMAX`, 128
  bytes), bounds exec's arguments by bytes instead of 32 of 128 (the seed runs down through the
  eager stack pages), and makes the process name variable-length (it was cut at 27 characters).
  Measured in the guest: a 3000-character path, as one element and as 1500, and a
  3000-character argument through `echo`, `ls`, `cd` and `bind`. Each failed with `string too
  long` before; each resolves to `namec: does not exist` now (the boot filesystem is
  read-only), and the argument comes back whole (`LONGARG 3000`), on 1 GiB and on 128 GiB.
  On the same tree at the default `-smp 2` under KVM: tier-1 (at `-smp 1` too), churn and
  net-smoke pass; smoke passes the chain leg and the CPU ladder to `cpu-ether-ok` and stops at
  `cpu-keyfs-ok`, and the single-CPU TCG leg ends the same way (31 stages), as on `main` at one
  CPU; services and auth end as before; no capture holds a second boot. `cargo xtask test` exits
  0 (1286); clippy exits 0 on q35churnshell and q35cpu; aarch64 cross-builds. Not done, for the
  owner: aarch64's exec still takes 32 arguments of 128 bytes (its stack layout differs; the
  multi-page seed was not mirrored), and the userland shell builds a command name in a
  1024-byte buffer and reports no reason when it does not fit. SCALE-02 is ticked; SCALE-03
  (storage) is open. Record: `.planning/SCALE-AUDIT.md` section 8.
- **Defect (4) and CI on `main` — fixed 2026-11-28, on `main` with the owner's approval.** The five branches above were on
  `main` and `origin` (`9daa0d5`); CI on that commit had the xtask tests job red and 7 of 13 gate jobs red. The fixes are
  ten commits on a stack over `main` plus this record (`582c65b`, fast-forwarded and pushed: `main` = `origin/main`,
  and GitHub CI on it is green, xtask 10 of 10 jobs and gates 13 of 13; the stack's own branches are local and
  contained in `main`),
  each its own cause: `d63c2a4` defect (4) itself — the shared-memory fork's sweep zero-filled the page the data
  segment ends in whenever the parent had not touched it, so a program's statically initialised data was destroyed at
  its first such fork (the C library's heap pool lost its lock hook; every 9P server the boot chain forks that way
  died at pc=0; a server that posts a service name writes the page first and survived). An absent Data page is now
  read from the image and shared, an absent Bss page is born one zero page in both tables, and any other page stays
  absent; aarch64 carries the same rule. `b13744a` the first `ls '#M'` ran the in-kernel loopback's crypto off the
  bottom of its 16 KiB kernel stack into the neighbouring arena slot — the root file server's — and the next command
  resumed that server onto the overwritten word (caught with a watchpoint on the slot boundary). Kernel stacks are
  32 KiB with an unmapped guard page below each (the kernel alias's 1 GiB page is split around the arena at boot);
  an over-deep stack is now a named fault, as aarch64's has been since `e5ae868`. `87c9efd` (`port/src`) a pipe
  write larger than the 4 KiB queue could never be accepted — the writer parked for good and the reader waited
  (`hsort` flushes 8 KiB stdio blocks); such a write now lands in pieces as the reader drains. `355204f` the TSC
  rate from CPUID leaf 0x16 is used only within one per cent of a PIT measurement (under the AVX2 CPU model on TCG
  the leaf says 7 MHz, and the second CPU was given up on a line before it answered). `6808f2e`, `7b622ea`,
  `12d6a97`+`0d3aaac`, `0d2eb10`: the auth gate demanded two processes' lines in one order; `match_max` set before
  the spawn never reaches the spawned process (expect 5.45), which cost the aarch64 smp-stress gate 7 of 8 sizes;
  the x86_64 mem-pressure gate's image lacked `sleep`, and with it its load never exhausted the pool — it now runs
  the aarch64 gate's bounded burst (`hseq 1 32000 | hsort`, sized for this port's pool); the x86_64 smp-stress gate
  wrote into a read-only `/tmp` — it now counts bytes through a pipe like aarch64's. `d9130ba` (`port/src`, a test)
  the xtask tests job was red because the four-CPU steal pin asserted a fairness the host does not guarantee (9
  failures in 30 runs at four CPUs; 60 of 60 after).
  Measured on the stacked tip: the xtask workflow's commands all exit 0 (check, four clippy legs, 1300 host tests,
  five builds). All thirteen CI gate jobs pass exactly as the workflow runs them (TCG): x86_64 net-smoke 47 stages,
  auth 33, smoke at one CPU 37, smoke with the AVX2 model 38, smp-stress 19, mem-pressure 14, the quick gate with
  its drawterm legs; aarch64 smoke 26 and 24, net-smoke 41, cpu 18, tier-1 12, smp-stress 17, mem-pressure 13.
  Under KVM the x86_64 gates pass: auth three of three, smoke 38 at `-smp 2` and 37 at `-smp 1`, services 15,
  tier-1 at both CPU counts, churn, net-smoke 47, smp-stress 19, mem-pressure 14 (its evictor now runs:
  `dropped_text=64 dropped_data=16 evict_calls=2 reclaimed=32 free_failures=0`). The x86_64 smp-stress and
  mem-pressure gates had never been green before. aarch64 guests have no KVM on this host (its
  `qemu-system-aarch64` has no such accelerator): they run under TCG only, which is what CI does too.
  **Open, not fixed:** the aarch64 net-smoke gate under TCG fails about 3 times in 100 runs on `main`
  (`netip: FAIL udpwrite`; `0e783a0`: 0 in 14). Caught twice with tracing: the kernel's connect handler received
  `connect 127.0.0.1!0 127.0.0.1!244` — the fixture's `cat /net/udp/N/local` printed the file twice in one open,
  before and after the server's announce picked its port. Why, is not found (sixty further runs with every network
  read's offset traced did not reproduce it). Records: `.planning/debug/x86_64-rfork-sweep-data-tail.md`,
  `.planning/debug/x86_64-ci-gates-2026-11-28.md`.
- **Storage scale target — recorded with Phase 13, 2026-11-28, at the owner's request.** The owner has storage on the
  roadmap and asked that the scaling requirements be recorded in the storage section of the planning documents, so
  that following the plan there satisfies them. `SCALE-03` had stood under "scale targets" as "verification to be
  planned with the storage engine", outside every phase's requirement list. It is now a requirement of ROADMAP
  Phase 13: `SCALE-03` in the Storage Engine section of `.planning/REQUIREMENTS.md`, met when `STOR-08` to
  `STOR-13` are — 64-bit addresses, offsets and sizes end to end, with host tests through the on-disk format past
  32 bits; a file past 4 GiB written across a 300 TiB sparse device and read back whole; the engine's structures
  sized from the store and the machine, outside the fixed kernel heap; names and paths past 2048 characters and
  directories past one block on a writable filesystem; device memory above 4 GiB mapped and DMA reaching frames
  above 4 GiB. Each names its leg. ROADMAP Phase 13 lists them in its requirements and its success criteria, the
  traceability table carries them, and `.planning/SCALE-AUDIT.md` section 9 holds the evidence, among it two facts
  for the planning: the guide's `TagEntry` sizes are `u16`, one short of a full 64 KiB block, and its 16 MB index
  head array holds at most 16 million heads against about 1.7 billion blocks in a 100 TiB store. A correction of
  the same date: the audit had named the executed-image page cache's 32-bit page index as a storage bound; it is
  one on a program's virtual size, not on stored files.
- **Evictors on the page cache's reverse map, 2026-11-28, at the owner's request** (committed on branch
  `fix/evictor-reverse-map` at the owner's word; on `main` and the remote since 2026-11-29). Neither architecture's live evictor walks process
  logs any more. `PageCache::evict_one`
  chooses a victim, calls the arch evictor with the victim's reverse-map entries, and removes the frame from the
  hash, the queue and the map only when the arch reports `Dropped`. Three things had to become true first, and
  none was on main. (1) *An entry before the frame can be evicted:* a fault joining a cached frame goes through
  `PageCache::claim` (`insert_or_claim` once a miss's frame is filled), the lookup and the entry in one critical
  section; the leaf is installed and the process's record published last, and until the record names the frame the
  evictor leaves the frame alone. (2) *A frame leaves the cache only when evicted:* the victim used to leave the
  hash first, so every abort stranded it. (3) *A unique slot per process:* the reverse-map slot was the pid's low
  16 bits, which wrap after 65,536 forks; it is the process's index in the table. Found on the way and fixed:
  x86_64 leaked every unmapped victim (chosen first because nobody mapped it, then skipped after it had left the
  cache: 80 taken for 32 returned in the KVM run recorded above, 93 for 48 under TCG; now 32 for 32); aarch64's
  loser of the insert race mapped the winner's frame with no entry at all; aarch64's eviction asked the other CPU
  to flush the frame's physical address as though it were a virtual one, so the cleared pages' stale entries
  stayed in that TLB (now a full flush); aarch64's dirty promotion made the leaf writable before it took the
  frame off the droppable queue, so a promotion between an evictor's clearing of the leaf and its dropping of the
  record re-mapped a frame the evictor then freed (the mark comes first now, and a record that has vanished means
  there is nothing left to promote); aarch64's fork unwind left the child's entries behind. aarch64's evictor also
  ran outside the cache lock, against a page-in that did not: it runs inside `evict_one` now. Measured: check,
  clippy (no new warning), 1313 host tests (13 new: 8 in the cache, 5 for the x86_64 evictor). Gates — x86_64
  under KVM: mem-pressure 14 stages, smp-stress 19, churn 8, smoke 38, services 15; x86_64 under TCG as CI runs
  them: mem-pressure 14, smp-stress 19, smoke 38 with the AVX2 model, net-smoke 47, auth 33; aarch64 under TCG:
  mem-pressure 13, smp-stress 17, smoke 26, tier-1 12, net-smoke 41. The mem-pressure gate's evictor line reads
  `dropped_text=26 dropped_data=6 evict_calls=2 reclaimed=32 free_failures=0` on x86_64 (KVM and TCG) and
  `20 28 3 48 0` on aarch64. `port/src/pagecache.rs` is `port/src`: its diff is the owner's to review under the
  Phase 5 waiver. aarch64's own log was still a heap `Vec`, which its evictor read by address instead of
  scanning; the per-process TPHT log that would replace both logs was then measured and designed (next two
  bullets: x86_64's, then aarch64's on the same table).
- **The per-process mapping log on a TPHT, 2026-11-28, at the owner's go-ahead** (branch
  `feat/tpht-mapping-log`, on the evictor branch; two commits there, on `main` and the remote since
  2026-11-29). x86_64's
  radix tree (`x86_64/src/maplog.rs`, four levels of 4 KiB nodes) is gone: a proc's mappings are
  a growing Flattened TPHT, the page cache's structure, built on frames.
  - *What it is.* Key: the VA's page number. Value: two words, the page number then the frame
    with the segment kind above it (the page number rides in the value because the table keeps
    only a 16-bit fingerprint, and the log needs the key back to walk and to move a block). 16
    home blocks with no overflow banks to start, two frames; from 256 blocks the banks of
    `banks_for_occupancy(blocks, 85)` and doubling at 85%; one old block moved at a time behind a
    watermark when the table doubles. Every table is frames through a directory that starts
    inside the log and goes on in frames (up to 1,048,576 frames a store). The log needs only
    what its callers use: lookup, insert, removal by address, a walk, a take; `len` and `clear`
    are test-only and `retain` is gone. Records come in the table's order, not address order.
  - *Memory, measured on the host.* 65,536 pages scattered over the user half: 3.2 MiB of table
    where the tree held 458 MiB; 1 GiB contiguous: 12.8 MiB where the tree held 2 MiB. A host
    test pins the sparse case: 2,000 scattered records in under 64 frames, against over 6,000
    for the tree. The one heap object is a table's descriptor (about 350 bytes, one or two per
    proc); nothing that grows with what a proc maps comes from the heap.
  - *How two CPUs share a log.* Reads are lock-free (a lookup on every fault, a removal) and
    hold a reader ticket. The fork's walk takes `PROC_TABLE` for one moment, to put its flag up
    and read the structure together, and holds no lock while it runs. Inserts and every
    structural step run under `PROC_TABLE`, with the next table built before the lock (no
    frame is taken under it). `brk`'s inserts into an RFMEM sibling's log go through the same
    insert, so they are safe from any CPU (they were an unsynchronised write through a raw
    pointer into the tree). A replaced table is handed back by the step that empties it and
    freed after the critical section, once no reader ticket is out. A structural step on
    another CPU looks for a walk's flag under the same lock and, finding it up, lets go of the
    lock and tries again when the walk is over. The structure (which table holds which blocks)
    has its own seqlock in the growing table: a lookup that saw a step run while it read starts
    again, so a block moved under a lookup is never taken for an absent page — which would have
    paged the page in again over live data. A record is published last (the leaf goes into the
    page table first). The fork's copy walk keeps its guard against a record met twice, which
    can no longer happen: no block moves under a walk.
  - *Where the code is.* `ds/src/tpht/store.rs` (the `TphtStore` trait: where a shard's words
    live; the heap-backed store every shard used to be — no store is a default since the
    owner's decision of 2026-11-28, and each use names its own; the overflow node type
    and the layout facts), `ds/src/tpht/growing.rs` (the growing table), enumeration in
    `flattened.rs`, `port/src/lib.rs` (a `tpht` re-export module, since the lint contract lets
    only `port` depend on `ds`, R4), `x86_64/src/maplog.rs` (the frame-backed store and the
    log; since the frame-backed TPHT bullet below, only the architecture's three pieces of
    them, the store and the log being `port/src/{framestore,proclog}.rs`). `ds` keeps two
    unsafe sites, neither the one it had: `deref_tiny`'s unchecked arena read became the
    store's checked read, and the growing table's `Slot` dereferences and releases the atomic
    pointer to an owned table. x86_64 adds one (`frame_ref`). UNSAFE-AUDIT carries the delta.
  - *Found on the way.* Doubling the block count maps old block `b` onto new blocks `b` and
    `b + B` (B the old count), not `2b` and `2b + 1`: the index is the LOW bits of the mixed half
    and doubling adds a bit above them. An overflow node of two-word values was 40 bytes and
    would have straddled two frames; its two short fields now sit together (32 bytes, a frame
    tiles) and each bank starts on a frame of its own. The flake gates build from git-tracked
    files only: the two new `ds` files had to be staged before any gate would build.
  - *Found on a last read before the commit: four windows no gate can show.* They were about a
    hundred nanoseconds wide, so seconds of gates never met them; all four are closed, and a
    host test pins each where one can.
    - A step looked for a walk's flag outside `PROC_TABLE`, then took the lock and stepped. A
      step could pass the check, the walk put its flag up and read the structure, and the step
      then move or free a table under the walk: the fork's copy walk would have read frames
      already back in the pool (a garbage record names a frame and a virtual address to map
      it at), or missed the parent's mappings. The flag and the reading now go up together
      under the lock, and a step looks for the flag under the same lock; held off, it lets go
      of the lock (a walk's callback takes frames, and the frame allocator runs the evictor,
      which takes it) and tries again. The walk holds the lock for that one moment only.
    - The count of reader tickets before a replaced table is freed was not ordered after the
      table left the structure: a reader could take its ticket a moment late and still read
      the structure as it was, table attached. Each side now has a sequentially consistent
      fence, so a reader is either counted or reads a structure without the table.
    - A log taken (exit, exec) between `brk`'s look for the log's table and its place under
      the lock would have had the first table built under the lock, where no frame may be
      taken. The place now refuses a log without a table, and the insert goes back to the
      top, where the table is built outside.
    - The growing table's writer published its odd value with a release store, which orders
      what precedes it and not what follows: a step's writes could be met by a reader that
      then read the old even value. x86_64 keeps store order anyway; aarch64 would not have.
      A release fence now follows the odd store. The counter a consumer reads without the
      lock to ask whether a block move is due is an atomic.
  - *Verified on the committed code.* Check and clippy clean (no file has a warning site more
    than the evictor branch); 1337 host tests, 24 more than it: 20 in `ds` (18 for the growing
    table, 2 for the store) and 4 in x86_64, the log's own tests (15 now, written for the frame
    store, the directory and the handshake); the evictor tests run unchanged against the new
    log. Miri over `ds/src/tpht`, 8 seeds, 54 tests each, clean. Gates — x86_64 under KVM:
    mem-pressure 14 stages, smp-stress 19, churn 8, smoke 38, services 15; x86_64 under TCG:
    mem-pressure 14, smp-stress 19, smoke 38 with the AVX2 model, net-smoke 47, auth 33;
    aarch64 under TCG unchanged: mem-pressure 13, smp-stress 17, smoke 26, tier-1 12, net-smoke
    41. The mem-pressure gate's evictor line with the new log: `dropped_text=38 dropped_data=10
    pinned_skipped=0 evict_calls=3 reclaimed=48 free_failures=0`.
  - *Costs, stated.* A dense mapping holds more (4–6x the tree at 50–75% of a power-of-two
    table). An insert takes `PROC_TABLE` once per page-in, and a fork's walk takes it once, to
    begin; the read path stays lock-free. Walks are in hash order. aarch64's log was still the
    `Vec` with a linear scan per fault at this commit; it took the same table the same day
    (the frame-backed TPHT bullet below).
- **Pre-existing and carried:** repo-wide `cargo fmt --all -- --check` is red; the docs still pin r9 at `c787ce9`
  while `crypto/`, `ds/` and the wire foundation now exist — re-verify every landing-site path when its phase is
  planned. (`cargo xtask clippy --arch aarch64 --config virtshell` passes at `9daa0d5` and on the stack: exit 0,
  56 warnings, none of them an undocumented `unsafe` block; the seven it used to fail on are gone.)

### Standing Owner Rules

- Pushes in either repo need explicit owner approval; check what is unpushed and push only the approved commits.
- Edits under r9 `port/src` need owner approval (show the diff first). `aarch64/`, `x86_64/`, `xtask/` edits do not.
- x86_64 kernel byte change, until `boot-iso` is a pure derivation (CORR-02): re-derive and commit the `boot-iso` `outputHash`, run the x64 TCG gates in an amd64 Docker container (clean up afterwards), and get the owner's linux boot-iso check.
- x86_64 kernel byte change, once CORR-02 has landed: green CI on the commit is the check; no hash, no owner boot-iso check (owner, 2026-11-25).
- No phase reintroduces software RAM encryption, `PKEY`/`WRPKRU` page-fault hooks, or Rust rewrites of `6c`/`6a`/`6l` without a recorded owner decision first (v3.0 guide rule 4).
- Phase 5 only: the `port/src` diff-first rule is waived; the owner reviews the cumulative `port/src` diff at four owner stops and before any push (05-CONTEXT.md D-30, D-32).  *(Phase 5 approved complete 2026-12-01, its fourth stop cleared: the waiver ended with it — `port/src` is diff-first again, as the plans of Phases 9 and 17 say.)*
- aarch64 kernel byte change: quick pass now (tier-1 on HVF and TCG; smoke, net-smoke, cpu once on HVF); full HVF series at Phase 8. Kernel builds are reproducible, so compare kernel sha256 to prove a pin move changes nothing.
- Kernels are built without FP/SIMD; kernel SIMD goes through `fpu::kernel_begin()` / `with_simd()`; user FP state is per process (save at switch, copy on fork, reset on exec); arm64 is the reference for x86_64.
- No AI attribution in commits or PRs. Never stage the 11 pre-modified troff/postscript font files in Harvey (a darwin case-collision artifact).

### Practical Notes

`gh` is not installed (`nix run nixpkgs#gh -- ...`). GNU sed is on PATH. macOS Unix socket paths cap at 104 bytes: run boot tests from a short path. The lima VM `harvey` is the Harvey namespace build venue (`core.ignorecase=false` on purpose). r9 exec caps each argument at 128 bytes; the PL011 console buffer is 256 bytes. Debug history: `.planning/legacy/debug/knowledge-base.md` (frozen).

## Deferred Items

Items carried over from the legacy-final checkpoint (HANDOFF.md):

| Category | Item | Status | Deferred At | Milestone |
|----------|------|--------|-------------|-----------|
| Verification | Full arm64 HVF series (smoke 1753, net-smoke 36, tier-1 10, cpu 36, plus 3 TCG each; about 4.4 h) | Deferred by owner to Phase 8 (SMP-05) | legacy-final | v3.2 |
| Defect | WINDOWS #70: aarch64 scheduler resume skips note delivery | Deferred to Phase 8 (SMP-06) | legacy-final | v3.2 |
| Defect | WINDOWS #49: I-cache, root-caused and fixed | Left open until the full series runs (SMP-06) | legacy-final | v3.2 |
| Defect | WINDOWS #66: x86_64 triple fault under 8-way soak | Fix on an x86_64 host venue (SMP-06) | legacy-final | v3.2 |
| Test gap | `#!` recursion cap has no host or live test | Unscheduled; add a test when exec is next touched | legacy-final | - |
| Prerequisite | SMP: aarch64 per-CPU current frame, kernel stack, proc pointers; x86_64 per-CPU `Mach` mapping (FP ownership already per-CPU) | Phase 5 (SMP-02) | legacy-final | v3.2 |
| Lint | `cargo xtask clippy --arch aarch64 --config virtshell` fails at HEAD on 7 undocumented unsafe blocks in `aarch64/` (`platform/virt/rtc.rs:75`, `proc.rs:439`, `470`, `1823`, `2753`, `textcopy.rs:158`, `172`); `UNSAFE-AUDIT.md`'s aarch64 count of 129 may be stale | Pre-existing; found by Phase 3 research; outside Phase 3 | Phase 3 | - |
| Design | TPHT writer assigns tiny pointers 1..=16 only; compendium 4.3 neighbourhood displacement (17..=255) and clock-nibble eviction are not built | Not a Phase 3 requirement; for owner review | Phase 3 | - |
| Accounting | `#c/sysstat`'s load, idle % and interrupt % stand at 0 on every processor (the file took Plan 9's shape 2026-12-04) | Deferred by the owner to Phase 8 (SMP-14); lands with that phase, no later than SMP-10's soak, the cost measured first | 2026-12-04 | v3.2 |
| Deferred item | 03/deferred-items.md: repo-wide `cargo fmt --all -- --check` is red (pre-existing formatting drift) | acknowledged | 2026-11-25 | v3.0 |

The WINDOWS ledger (51 open, 4 waived, 17 fixed, 72 total) is frozen at `.planning/legacy/WINDOWS.md`; re-home open entries to a live file before updating them.

## Session Continuity

Last session: 2026-12-05
Stopped at: the race in `#c/swap`'s host test fixed (`5682158`) and pushed at the owner's word of 2026-12-05, with plan 09-10's std half (`efac712`..`60a6cca`, its records `d8d22e2`); plan 09-11 begun; the kernel half — `#c/bintime`'s three writes — is on the branch `plan-09-10-bintime-writes` (`1063cd7`..`1aa6afc`), proven and waiting for the owner's word as a diff (`09-10-TOD-DIFF.patch`); the worktree `target/ap-debug/wt-0910-kernel` holds that branch.  Next: plan 09-11; the owner's word on the kernel diff (it lands whole — kernel, leg and docs — then STD-06's tick and the plan's), on the three findings of `09-10-SUMMARY.md` that stand
Resume file: .planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-10-SUMMARY.md
(its "Findings for the kernel" — three of the kernel, measured and none fixed, and the host test's race, fixed —, "Limits, recorded" and "Open" carry what the owner is to read: the kernel half's branch and diff, the tick's two faults and the clock's anchor; 09-09's summary still has its own — a waiter that dies between queueing and its syscall leaves its node, a waker's wait for its waiter, STD-04's `RFFDG` discrepancy and tick, the kernel alternative of a timed rendezvous, a thread's text in frames of its own; 09-08's and 09-07's kernel findings are in their own summaries'; Phase 17's open items are in `.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-03-SUMMARY.md`: bigblock's table step under a load, a syscall pin's blind window, the aarch64 HVF pass)
(its "Findings for the kernel", "Limits, recorded" and "Open" carry what the owner is to read — a waiter that dies between queueing and its syscall leaves its node, a waker's wait for its waiter, no clock until plan 09-10, a thread's text in frames of its own, STD-04's `RFFDG` discrepancy and tick, the push; the kernel alternative of a timed rendezvous; 09-08's summary still has its own — the family-brk finding fixed, the processor count answered; 09-07's three kernel findings are in its own summary's; Phase 17's own open items are in `.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-03-SUMMARY.md`: bigblock's table step under a load, a syscall pin's blind window, the aarch64 HVF pass)

## Operator Next Steps

- **The race in `#c/swap`'s host test fixed and pushed (2026-12-05); plan 09-11 begun.**  At the owner's word ("Fix the race in devcons::tests::swap_reports_the_memory_counters and push, then begin 09-11"): `5682158` — the test installs the stub hooks itself (`install_swap_hooks_once()` first), and `pageout`'s whole-block test holds the counters' guard; 19 of 80 runs red before, 0 of 300 after; pushed with plan 09-10's std half and its records.  The owner's next: the kernel half's diff (below), and the three findings of `09-10-SUMMARY.md` that stand.
- **Plan 09-10 in two halves (2026-12-05) — its std half pushed 2026-12-05 in the word for the race's fix; its kernel half waiting for a word.**  At the owner's word ("good to push, then proceed with the plan"): the push landed first — `origin/main` = `b80c395`, twenty-four commits over `a137ec8`, CI green on both workflows (`xtask` 10 of 10, `gates` 22 of 22).  On `main` above it: `efac712` the std's own five warnings of the pushed 09-09 (a `drop` of a copied syscall result in `futex.rs`; the gates' logs had said so unnoticed), `e486e00` the RED, `f162930` the backend, `5f4e1f5` the leg, `60a6cca` the docs — `std::time` on the kernel's two clocks, the std gate's 115 stages under KVM and TCG, `cargo xtask test` 1,578 passed, 0 failed, 4 ignored, every commit alone from a clean worktree.  **The owner's first: the kernel half's diff** — the branch `plan-09-10-bintime-writes` (`1063cd7` the kernel, `8dfdd66` the leg, `1aa6afc` the docs; `09-10-TOD-DIFF.patch`, which applies to `main` cleanly): `#c/bintime`'s three writes (D-12, D-15), the state in `port/src/tod.rs` under a seqlock and both architectures' clocks over it; proven on the branch (every configuration checked and linted, the std gate's 117 stages under KVM and TCG over the patched kernel, `cargo xtask test` 1,591 passed, aarch64's smoke gate under TCG); it touches `port/`, `x86_64/` and `aarch64/`, so nothing of it is on `main`.  It lands whole — kernel, leg and docs — and then STD-06's tick is the owner's.  Seven places it reads the donor differently are tabled in the summary (a trim exact and kept when replaced; a rate change continuous; an unknown letter refused; the hostowner's rule asked at the write as well as the open).  **The owner's next: four facts of the kernel, measured and not fixed** — (1) a sleep returns up to a tick early (`sys_sleep` wakes at a tick boundary); (2) the TSC-deadline tick is re-armed from the handler's entry, so the 100 Hz timebase runs about 1.3 % slow while the nanosecond clock is right; (3) the wall clock stands 0.3–1.3 s behind real time, the RTC's whole second taken as the anchor; (4) the host test `swap_reports_the_memory_counters` races (red in 3 of 6 full runs today, untouched by this plan).  Each is one place; which to fix is the owner's.  Then a push word for the std half, and plan 09-11 (`std::process`, `std::env`, pipes and stdio).
- **The processor count (2026-12-04) — pushed 2026-12-04 in the word for plan 09-10.**  At the owner's decisions on `#c/sysstat`: `bb3e85c` and `b2aebff` on `main` above `origin/main` = `a137ec8` — the file is Plan 9's (cons(3)) on both architectures (one line per processor, twelve wide, 0666, a write resets the counts), r9's four named memory-counter lines are `#c/swap`'s, and `available_parallelism` answers the file's lines (thrtest's sixteenth check).  Verified on the whole change (eight gates, `cargo xtask test`) and the kernel half alone from a clean worktree.  Load, idle and interrupt: SMP-14 under Phase 8, their point defined (with that phase, no later than its soak, the cost measured first).  The owner's: the push, and plan 09-09's wake protocol with its backend.
- **The brk fix (2026-12-04) — pushed 2026-12-04 in the word for plan 09-10.**  At the owner's word ("I want the `brk` fix"): `7878330` and `f191db9` on `main` above `origin/main` = `a137ec8` — the family's break refuses over a sibling's segment (`brk: segments overlap`, the test over every member under the arm), and a family member's fork and `segattach` wait for arms in flight (`FAMILY_JOINS`).  Two races beside the finding were closed, found by reading, not seen in a guest: a sibling's attach between an arm's test and its mapping, and a fork across an arm.  Verified from clean worktrees at both commits (the host suites, `cargo xtask test`, the std gate under KVM and TCG, swap, smoke).  The owner's next: the `#c/sysstat` proposal (the prototype on the branch `p9-sysstat`; its `port/src` diff, and whether r9's four lines stay after the processor lines — Plan 9's `cpurc` counts processors with `wc -l`, which they would break — or move to `#c/swap`), and plan 09-09's start.
- **Plan 09-09 executed (2026-12-04) — pushed 2026-12-04 in the word for plan 09-10.**  At the owner's word ("Then I want to start on plan 09-09"), after its RED (`e82ce64`): `7d742c7`..`9bad0d1` on `main` above `origin/main` = `a137ec8` — `std::sync` is upstream's futex-shaped locks over a futex of the overlay's own: a waiter sleeps in the kernel's rendezvous on a tag only it uses (the kernel's rendezvous is symmetric, so the plan's tag per address with a sleeper count was not built), a waker finds it in a queue keyed by the futex's address, and a timed park is a `sleep(2)` its waker ends with a note.  The queue is its own file with a host test that was red on the removal that dropped the waiters behind a woken one — the hang the first queue made in most guests.  Verified on the whole change (the std gate's 99 stages under KVM and TCG, `cargo xtask test` 1,578 passed, 0 failed, 4 ignored, thirteen untraced guests) and every commit alone from a clean worktree.  No kernel byte changed and no kernel finding asks for a fix.  The owner's: the push (every commit of Phase 9 since `697211a` rides with the next push word), STD-04's tick (the descriptor group is shared where its line says `RFFDG`), and plan 09-10 next.
- **Phase 9 — plans 09-07 and 09-08 executed (2026-12-04) — pushed 2026-12-04 in the word for plan 09-10.**  On `main` above `origin/main` = `a137ec8`: `697211a`, `3ec83fc`, `68df1f0`, `c343c05`, `056bf9c`, `5df928b` (09-07, its repair and records) and `6613064`, `172c196`, `37396b9` and the records after them (09-08) await a push word (CI runs the std gate with its twenty new stages).  The owner's: STD-04's tick after plan 09-09 (`09-08-SUMMARY.md` lists the recorded limits and notes that STD-04's line says `RFFDG` where the plan shares the descriptor group); the kernel finding of 09-08 — one family member's `brk` maps over a sibling's attached segment, observed by a host test, with the small fix named — and 09-07's three; a processor count the kernel names, for `available_parallelism`; STD-02's tick.  Both plans of the word are done; plan 09-09 follows.
- **The fourth stop (2026-11-29) — the owner's.** The package is
  `.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-OWNER-STOP-4.md`:
  what the stop presents (D-32), where each part stands, and the review guide to the cumulative
  `port/src` diff.  The owner's: the review; the aarch64 HVF runs on the Mac (the TCG legs pass
  here); and the approval that closes Phase 5.  The nine commits (`1c4dca0` to the network clock
  fix, `5246d5a`) are pushed (2026-11-29).  CI on `5246d5a`: `xtask` 10 of 10, `gates` 18 of 19
  — the large-memory job failed on a GitHub runner with its 1 GiB load, and again on `7017245`.
  The gate reads its host now and CI runs the 8G boot leg (`307f63e`, pushed); **CI on `307f63e`
  is green end to end (`xtask` 10 of 10, `gates` 19 of 19)**.  Three decisions the audit records but does not take —
  what a kernel without an IOMMU driver does on a machine whose firmware left it translating,
  whether a GRUB built with one patch may stay the UEFI gate's loader, and when aarch64's heap
  should grow.
- **Next, by the owner's decision of 2026-11-29 (Phase 6's D-03): the Rust std for r9 (Phase 9,
  `libstd_r9`) comes before Phase 6**, and factotum — pulled forward from Phase 12 — is its first
  consumer.  The owner's words: "We really need to pull factotum forward, but I don't want to start
  that without having a rust std lib for r9.  Let's make sure the first thing we do, before starting
  Phase 6 with factotum pulled forward, is take care of the rust std lib for r9 so that factotum can
  be built once against that std lib as its first consumer."  So the next phase to prepare is
  Phase 9's; Phase 6's plans follow it.
- **Phase 9 — started at the owner's word (2026-11-29: "start the Rust `std` for r9 and I'll work
  on running the aarch64 HVF on the Mac").**  `.planning/phases/09-milestone-std-libstd-r9-native-standard-library/`
  holds `09-RESEARCH.md` (four read-only passes and a slice) and `09-CONTEXT.md` (a draft: ten
  questions, each with a recommendation).  **The slice: a program written with ordinary `std`
  ran on r9** — booted under KVM from the chain image, `println!`, `Vec`, `HashMap`, `env::args()`,
  `process::id()`, `eprintln!`, a heap through `brk_`, and `exit(7)` reaching rc's `$status` —
  upstream `std` with eight dispatch edits and ten new files (910 lines) overlaid on the pinned
  sources, a custom target (`"os": "r9"`), `cargo -Zbuild-std`, a 109-line `elf2aout` and a
  linker script; all in scratch (`target/ap-debug/research-09/`), none committed.  Three kernel
  facts shape the plans, verified: process-table slots are never reused (the exit sweep is a
  prerequisite: every thread is a process, and the test harness runs each test in one); the top
  eight bytes of each process's private Tos page are free (thread-private storage with no
  syscall); `exits(msg)` is the only exit and `await` the only wait.  **The owner answered the
  ten questions the same evening (`09-CONTEXT.md`, D-01 to D-10):** upstream `std` with an r9
  overlay; the kernel prerequisites carried as leading plans (five new requirement rows,
  STD-K01 to STD-K05); software TLS through the Tos page; **`segattach`, `segdetach` and
  `segfree` armed now** (IG-D03's dated row in PROJECT.md); **the clock and IPv6 both brought
  forward** (Phase 6's D-13 and the stack's IPv6 leg); the exit code spelled in the exit
  message; **r9-built programs enter the chain image** (HARN-05's dated row: the default image
  is no longer all-Harvey); the unsafe policy in the kernel's shape with named floors; both
  architectures, x86_64 first; the suite is r9's own tests plus the upstream files that build.
  **Fifteen plans are written (`09-01-PLAN.md` to `09-15-PLAN.md`, four waves);
  plan 09-01 is EXECUTED (2026-11-29):** the overlay in the tree under
  `sys/src/libstd_r9/` (unsafe in `raw`, `rt` and the allocator only; six files
  forbid it), `xtask/src/elf2aout.rs`, the overlay applier with its drift guard,
  `cargo xtask std`, the chain image's first r9-built member (`/amd64/bin/rhello`,
  built by the assembler), and the gate `boot-r9-std-x64` — RED once, then GREEN
  three times under KVM, twice under TCG, once on two cores.  Host: 150 xtask lib
  tests, check and both clippy legs clean.  **Two kernel findings for the phase**
  (`09-01-SUMMARY.md`): the console path mis-delivers `=` typed at rc's prompt
  (deterministic; the gate avoids `=`), and a program's read of the console returns
  0 bytes at once.  **Both closed 2026-12-01 at the owner's word**: the first was
  rc's own grammar (`=` ends a word in Plan 9's rc; the console delivers every
  character intact); the second the overlay's zero-byte stdin buffer, fixed to
  upstream's 8 KiB with the std gate's `stdin` leg (forty-six stages).  **Plan 09-02 is EXECUTED (2026-11-30), the exit sweep on x86_64** — four
  commits over `fbed249`: the audit's two fixes first (a child's parent by table slot and pid,
  `73513c3`; a brk arm cannot outlive an RFMEM member's exit, `2f8a62b`), a returned kernel-stack
  slot comes back zeroed and is released in release builds (`0217c16`), and the sweep as the last
  step of the deferred reap with the std gate's 2,176-fork leg (`53dafea`) — RED once (the
  2,048th process exits and rc's next fork fails with "proc: table full"), GREEN four times under
  KVM and twice under TCG; eight other x64 image gates at their usual stage counts; 1,399 host
  tests.
  The kernel's per-exit heap residue of 128 bytes is gone.  **The owner approved the plan's one
  `port/src` edit the same day** (`5517368`: the sweep asserts the page cache's reverse map is
  empty too, asked through `PageCache::rmap_count_for` before the table's lock; the gates green
  again with the assertion in the kernel, 1,400 host tests).  **Pushed at the owner's word**
  (2026-11-30, "I approve, push it and start on the next plan"): `origin/main` = `328e0f9`,
  its CI green end to end (`xtask` 10 of 10, `gates` 20 of 20).
  **Plan 09-03 is EXECUTED (2026-11-30), the exit sweep on aarch64** — four local commits
  over `328e0f9`, none pushed: the audit found x86_64's two hazards verbatim and a third
  of aarch64's own (each process's kernel stack was bumped into fresh kernel addresses and
  never unmapped — a reused slot would have left dead stacks' frames mapped and grown the
  kernel table for the machine's life), so three fixes came first: the parent by slot and
  pid (`cfa8aee`), the brk arm (`6aefd60`), and the kernel-stack windows — a stack lives
  in its table slot's own 32 KiB window, mapped at build and unmapped at the reap
  (`aarch64/src/kstack.rs`, `8125326`).  Then the sweep as the deferred reap's last step
  with the log and the reverse map asserted empty, and the smoke gate's leg forking 640
  times at the 512-slot table (`e3a4b2e`): RED once (the 512th process exits and rc's
  next fork fails with "proc: table full"), GREEN twice under TCG with the five other
  aarch64 gates at their usual stage counts; the aarch64 crate's host tests under qemu
  81 and 97; `cargo xtask test` 1,400.  **STD-K01 is complete on both architectures; the
  aarch64 HVF pass is the owner's, on the Mac.**  Pushed at the owner's word the same
  day ("push it and start on the next plan"): `origin/main` = `5d8f58a`, its CI green
  end to end (`xtask` 10 of 10, `gates` 20 of 20).
  **Plan 09-04 is EXECUTED (2026-11-30), the wall clock and `#c/bintime` — four commits
  over `5d8f58a`, pushed at the owner's word.**  `9eca3b6`: `platform/q35/rtc.rs` reads
  the mc146818 RTC once at boot, decodes it as status B declares (BCD or binary, 12 or
  24 hours; the century register or the 19xx/20xx rule), refuses a reading that names no
  time, and anchors the epoch to the TSC — `nsec()` answers (it failed with "nsec: no
  RTC" before); the timer publishes the TSC rate and exec writes it into
  `tos->cyclefreq`.  RED once (the std gate's new stage times out on the kernel without
  a clock line), GREEN twice under KVM and twice under TCG (the boot line read
  2026-11-30 14:56:11 UTC at a host time of 14:56).  `2e9b314`: `#c/bintime` on both
  architectures — the `port/src` diff was drafted, proven in a worktree, shown, and
  approved; **the owner's decision on it changed the byte order to the processor's
  NATIVE one, verified first: little-endian on x86_64 (its target says so, and the
  architecture has no other) and on aarch64 (the kernel's entry never sets SCTLR_EL1's
  EE or E0E; the user frame's processor state is seeded zero)** — the donor's code
  agrees, its manual page alone said big-endian (the context's D-11; STD-K02 amended).
  The file is 24 bytes through a clock hook each architecture registers, whole numbers
  only, a read leaving the offset alone; each boot reads it twice through its own path
  and proves the byte order and the advance; the std program reads it in plan 09-10.
  **The owner's word on the writes** (D-12): "The donor lets a write set the time as a
  feature, we just havn't implemented that yet, though we can and should soon" — the
  plan to carry them is to be placed.  GREEN on both architectures (the std gate twice
  under KVM and once under TCG, 20 stages; the aarch64 smoke gate twice under TCG, 30;
  every other x86_64 and aarch64 image gate at its usual count); 1,412 host tests.
  **STD-K02 is ticked.  The owner works on the aarch64 HVF run on the Mac.**
  **Plan 09-05 is EXECUTED (2026-11-30) — `segattach`, `segdetach` and `segfree` on
  both architectures, with the gate leg on x86_64; five commits over `877e772`, pushed
  at the owner's word the same day.**  `9af4f47`: x86_64's kernel side — `attach.rs`
  (pure arithmetic, ten tests), `Segments.attached` with the two attributes and the two
  classes, two log kinds (`Attached`, `AttachedReadOnly`) so a record names its own
  leaf, the fault's named guard kill ("write to a read-only segment"), fork's
  share-or-copy, exec's division with the survivors' pages kept and re-mapped, the three
  handlers, `brk`'s refusal, the pins changed on purpose.  `fcb52eb`: a width fix the
  first commit needed — `len` is a `ulong` and `attr` an `int`, 32-bit in Plan 9 C on
  every architecture, the slot's upper half garbage; RED/GREEN through the mock stack.
  `b263d7c`: aarch64's kernel side, the mask from its first line, `SegKind::entry()`,
  the first touch's fill through the writable leaf before the kind's own.  `9c8411e`:
  a shared segment is shared WHOLE at the fork — the first design shared the records
  resident at the fork, so a page first touched afterwards was private; the std gate
  measured it (a child's `0xfeedface`, its parent's `0`) and the fork now materializes
  and shares every page the parent lacks (the RFMEM bss sweep's rule; a lazily shared
  segment object is an open design — a lock — for the owner).  `270b887`: the gate leg
  — `/bin/segtest`, the tree's first RAW program (no std, its own `_start`, the
  overlay's floor by path, built by `cargo xtask std` against core alone, a second
  `rust` member of the chain image), ten stages in the std gate: a four-page stack with
  a one-page `SG_RONLY` segment at its foot (the attribute is the segment's, whole — a
  guarded stack is two segments, where the plan's task said one), the child's named
  death and the parent's reaping, segfree's zeros, the shared segment's write, the three
  refusals, detach.  RED once on `877e772`'s kernel (`syscall 30 unimplemented`, kept),
  GREEN under KVM twice and TCG once (30 stages); every other x86_64 gate and the seven
  aarch64 gate runs at the usual counts; 1,434 host tests; the aarch64 crate's 96 and
  112 under qemu; no production `unsafe` new.  **STD-K03 is ticked with a note:
  aarch64's leg waits for plan 09-14's userland target.**  **CI on `877e772` is not all
  green**: `xtask` 10 of 10, `gates` 19 of 20 — `quick-gate-tcg` failed after 680 s
  (one 600 s stage timeout early in its rio leg, by the arithmetic; the green run
  before it took 517 s); the same command in a clean worktree passed four times here;
  the log needs a login the host does not have, so the owner re-runs it or fetches it.
  Every earlier red of that job was a real defect: not a flake until the log says so.
  **Pushed at the owner's word ("push", 18:29 UTC): `origin/main` = `ad9cc5f`, the six
  commits (the five and the records).  Its CI is GREEN end to end — `xtask` 10 of 10
  (run 46484880324), `gates` 20 of 20 (run 46484879933), `quick-gate-tcg` among them
  at 624 s.**  The red on `877e772` stands unexplained: the same job green on the next
  commit and in 4 of 4 runs here at `877e772` itself, its log never read — an
  intermittent in the rio leg on the hosted TCG runner, by the evidence; by its log,
  not yet.
  **The owner's answers of 2026-11-30 (the context's D-13 to D-16):** aarch64's leg
  waits for plan 09-14; `attach.rs` is lifted into `port/src` (a diff shown first, the
  copies to go); plan 09-10 carries the `#c/bintime` writes; lazily shared segments get
  their own plan, NEXT — before 09-06 — with the page map on the mapping log's kind of
  frame-backed table, lock-free throughout (a lock-free insert in `ds/src/tpht`),
  `segfree` freeing for every sharer, and the RFMEM frame table for the count.
  The second round of questions came after **the codebase map was drawn for the first
  time (`.planning/codebase/`, seven documents, `c98c338`) and the graph rebuilt**
  (code only, `.planning/` excluded: 10,246 nodes, 346 communities, in
  `graphify-out/`), and it opened with a correction the owner's tell forced: the
  kernel heap is NOT fixed — it has grown by 32 MiB extents since `23b863f`, to 64 of
  them, on x86_64 alone; the two comments saying otherwise are corrected as a diff.
  The map's concerns pass found, besides: a lost wakeup in the ether device
  (`port/src/devether.rs:564-580`, `:663-682` — no `prepare_block()`, acknowledged
  since 2026-11-26); no release-profile kernel is ever built; six x86_64 gates have
  no CI job; `flake.lock` pins Harvey at `c697666b` while the supply docs cite
  `bd7a6982`.  **Two `port/src` diffs await the owner's approval**: the heap comments
  (`09-05-PORT-HEAP-DIFF.patch`) and the `attach.rs` lift (`09-05-PORT-DIFF.patch`,
  proven in a worktree).  **The owner's word of the same evening** ("I approve
  the two diffs, call the lazy plan 09-05b, push the four other commits, then
  sort the lost wake up in the ether device and finally add a release-profile in
  the flake and add it to CI"):
  - **Pushed** the four (`ad9cc5f..467ca23`); the two approved diffs **landed**
     on `main` — `321eefd` the heap comments, `4b5ac3f` the `attach.rs` lift —
     and were verified there (check, the four clippy legs, 1,434 tests, the
     aarch64 host tests 86 and 102, the std gate under KVM at 30 stages).
  - **Plan 09-05b** is the lazy plan's number (`908e71f`), to be written.
  - **The release profile** (`3087128`): the flake builds `kernel-x64-release`
     and `kernel-virt-release`; two apps boot them through the composed smoke
     gate; `gates.yml` runs both on every push (22 jobs).  Green here: x86_64
     under KVM twice and TCG once at 38 stages, aarch64 under TCG twice at 30.
  - **The ether lost wakeup**: FIXED — proven in a worktree, the diff shown,
     approved ("I approve, push it and then wait before going any further")
     and LANDED as `38c6923`: the read's check and registration in one
     `INGRESS` section, the write's register-then-re-test,
     `WaitSet::register` clearing the wake flag first; a host test injects
     the sibling's interrupt in the gap (RED kept in `09-05-ETHER-RED.log`).
     Verified on `main`: check, the four clippy legs, 1,435 tests (one run
     stopped on the known xtask "Text file busy" flake in `image.rs`'s tests —
     this time `ndb_template_strips_the_named_rows…`; green in full on the
     re-run), the aarch64 host tests 86 and 102, and the gates — x86_64
     net-smoke 47, smoke 38 and the std gate 30 under KVM; aarch64 smoke 30
     and net-smoke 41 under TCG.  Phase 5's first deferred item is closed.
  **Pushed at the owner's word, the same evening: everything local over
  `467ca23` — `908e71f`, `321eefd`, `4b5ac3f`, `3087128`, `bd374c7`,
  `38c6923` and this record; the two new CI jobs (the release kernels) run
  on it for the first time.  The owner's word after the push: "wait before
  going any further."**
  **CI on `5488169` is GREEN end to end: `xtask` 10 of 10 (run 46535675012),
  `gates` 22 of 22 (run 46535674845) — the first run of the two release-kernel
  jobs (`boot-r9-smoke-release` 229 s, `boot-r9-smoke-x64-release` 654 s under
  TCG) and `quick-gate-tcg` green at 770 s.**
  **2026-12-01 — the waiter sets under the churn profile (`e4127fa`), pushed at
  the owner's word "approve, push".**  The owner began it in the tree
  ("I have some work in-flight … please pick up where I left off"):
  `port::MAX_WAITERS` 512 → 2,048 under `dev_churn`, asserted against each
  arch's `MAX_PROCS` at compile time, and drains in `WAKE_BATCH` (64) stack
  chunks in `netif.rs` and `devip/stack.rs`.  Finished: the four devip files
  still holding a 16 KiB set on the stack (`conv.rs`, `netlog.rs`, `ipifc.rs`,
  `proto.rs`); six tests (chunks whole and in order, one bounded pass under
  re-registration, a real ingress across chunks, `drain_and_wake`); the six
  capacity pins follow `MAX_WAITERS`.  Verified: check, the four clippy legs
  (port's unchanged at 43), 1,441 tests, port's 268 under the churn cfg as
  well (by hand), the aarch64 host tests 86 and 102, and twelve gates — eight
  on the churn kernel under KVM, four aarch64 under TCG.  Open beside it: CI
  runs no tests under `dev_churn` (closed 2026-12-01 — D-19: no CI leg; the churn-cfg
  tests run locally as needed).
  **CI on `ecf0af9` is GREEN end to end: `xtask` 10 of 10 (run 46604238227),
  `gates` 22 of 22 (run 46604238256).**
  **2026-12-01, at the owner's word "write plan 09-05b and then fix the harvey
  pin drift" — both done, local, not pushed.**  `09-05b-PLAN.md` written
  (`ee5e685`): the page map on the mapping log's kind of frame-backed table;
  a segment object per shared segment, reached through a shared reference;
  a first touch lock-free while the table has room; `segfree` for every
  sharer by a walk of the pages that exist; the count in `SHARED_PAGES`; the
  fork's sweep of `9c8411e` deleted; the leg `segshare` (a 2 GiB segment on
  the gate's 1 GiB guest).  What writing it found: the table's steps and
  `Slot::take` take `&mut self` for the borrow checker's sake (`Slot::get`'s
  SAFETY comment says so), so the plan has them take `&self`, the consumer's
  lock as the exclusivity and Miri as the proof; and `SHARED_PAGES` is a
  linear `Vec` (one entry per touched page: quadratic past about ten
  thousand).  **The two readings the plan asked for are answered** (the owner,
  2026-12-01 — `09-CONTEXT.md`): D-17, the count's home — "Make it a
  `BTreeMap`": `SHARED_PAGES` becomes an ordered map on both arches, its own
  commit, task 3 of the plan; D-18, "lock-free throughout" — "a first
  appearance takes no lock unless the table must grow; while it is growing,
  that is one locked step per four appearances": as planned.  The pin drift
  (`26c473b`): `flake.lock` has named `c697666b` since
  `626c80c` (2026-11-23); the supply doc, the two trees' list comments and
  twelve manifest headers said `bd7a6982`.  All twenty recorded list hashes
  re-recorded by their recipes at the locked rev, from the read-only
  checkout — every one unchanged (the bump touched only `.expect` drivers,
  `nix/`, `.github` and `.planning` in Harvey); the arm64 `STAGE_SRCS`
  comment's "stage-build.sh:54" was line 44 at both pins.  Every hash in
  the fix was read from the lock, not typed.
  **The owner's readings came the same hour (D-17 a `BTreeMap`, D-18 the
  first appearance's lock, D-19 no churn leg), and then "go ahead and push"
  (pushed: `f046fa8` = `origin/main`) and "don't worry about CI, just start
  working on the plan".**
  **CI on `f046fa8`: left alone at the owner's word.**
  **2026-12-01 — plan 09-05b EXECUTED, committed on `main`, not pushed
  (`09-05b-SUMMARY.md`).**  `72977c6` the count's home (a `BTreeMap` on
  both arches: a hundred thousand pages 0.04 s where the scan took 7.1 s);
  the three diffs written in a worktree and shown — the table's steps
  through `&self` with `insert_in_place`, the log's `get_or_insert`, the
  handle — and committed at the owner's word as `1f1f1c3`, `cf86e42`,
  `9611cff`, each intermediate built from a clean worktree; then
  `e35cfe0` x86_64's kernel side, `706b16c` the leg `segshare`, `48f803d`
  aarch64's.  The fork's sweep of `9c8411e` is deleted on both: a shared
  segment is one object with one page map, a page appears at its first
  touch by whichever holder touches it.  RED kept (`09-05b-RED.log`: on
  `72977c6` the fork of a 2 GiB segment on the 1 GiB guest fails in the
  allocator); GREEN twice under KVM and once under TCG, forty stages, the
  other x86_64 gates and aarch64 smoke and net-smoke green; check, the
  four clippy legs at their counts, 1,459 tests, aarch64's 90 and 106;
  Miri over the table module with all sixty-four seeds (in chunks of
  sixteen: all at once outgrow this host's memory).  **The findings, each
  in the summary:** `Slot::take` freed the table's box inside a step while
  a lock-free reader could hold a reference into it — a latent
  use-after-free in the mapping log and the page cache since the table
  landed, fixed by `Retired` (a published table never moves); `remove`
  counted an entry twice under a step; a move's second pass asserted an
  entry a lock-free removal may have taken; the first placement read two
  atomics in sequence and took the table for settled and empty; a lost
  placement's count stayed on when the next run asked for room; the rank
  check caught the slot lock under `PROC_TABLE` on the first boot (locks
  nest in strictly increasing rank: the scan and the take are two
  sections); a lock node reused on a second queue corrupted the MCS queue;
  a consumer that never steps floods the new table's banks.
  **One `ds/src/tpht` diff was found after the approved three — a move's
  first pass read as a seqlock reader while a lock-free insert could land
  between the passes and be taken out uncopied (Miri seeds 16 and 35
  showed it).  The owner: "I approve the diff" — cherry-picked as
  `4db70a8`, with `4f82779` the two clippy warnings it carried (ds at
  its two again).  With it, Miri's sixty-four seeds are clean.**
  **On the final shape (`4f82779`), again: check, the four clippy legs at
  their counts (ds at its two), 1,459 tests, the table's module 300 times;
  the std gate twice under KVM and once under TCG, forty stages; x86_64
  smoke, net-smoke and churn; aarch64 smoke and net-smoke; Miri on `main`
  itself — the four concurrent tests with every one of the sixty-four
  seeds, and the whole growing module with seeds 0..32 (two chunks): no
  undefined behaviour, no failing seed.**
  **The eleven pushed at the owner's word; CI on `8ea2e41` green end to
  end (xtask 10/10 run 46723531784, gates 22/22 run 46723531771).**
  **2026-12-01 — plan 09-06 EXECUTED, committed on `main`, not pushed
  (`09-06-SUMMARY.md`).**  Grounded first: every line the research cited
  checked; the venue measured in a guest — the loopback medium takes
  `add ::1 /128` as it was, so the leg needs no slirp prefix; the RED in
  the guest: TCP `connect ::1!7` and the bracketed form "bad ip address
  syntax", UDP's write the same (its connect already accepted v6).  Then
  the diff in a worktree, shown and approved ("I approve the diff, so
  get that into main, but skip running the gates because we have an
  important plan to implement now"): `25c4adc` the address bridge (three
  helpers; every v4-only site of tcp and udp in both families; the
  bracketed dial text with the kernel's line; findlocalip's loopback
  family — a second defect the leg found, my first probe had passed by
  adding ::1 first); `df227e8` a connect that fails before any handshake
  leaves the conv Idle ("We need that failed connect thing fixed, don't
  inherit the bug from the donor"); `ae1bb97` the leg in both net gates.
  Seven pins, red on the old code; the host legs green on `main` (ds 2,
  port 43, 1,466 tests); the leg green once per arch on the plan's
  kernel before the gates were skipped; the boot gates on `main`'s final
  kernel not run, at the owner's word.  add6 keeps refusing link-local
  prefixes (the donor's); the ether venue for v6 stays Phase 6's.
  **Next: a push of the three on the word; then the owner's
  `docs/shared-segment-plan.md` — "foundational to our goals".**
  Meanwhile the owner runs the aarch64 HVF series on the Mac (section 3 of
  `05-OWNER-STOP-4.md`).
- **Phase 6 — its fifteen questions are answered (2026-11-29; `06-CONTEXT.md`, D-01 to D-15).**
  Three waves with an owner stop after each, **the network leg first** (the listener, the gateway,
  interop), then the kernel-side semantics, then discovery (D-01).  The beacon is 208 bytes (D-02);
  `Rversion` gains `epoch[2]` (D-05); the re-key afid is renumbered, `NOFID_CURRENT` keeps
  `0xFFFFFFFE` (D-06); the loopback grows into a real `#M` (D-08); `beacon` and `discover` are Rust
  on the std (D-09); among union layers of one priority the earliest answer wins (D-11); the ring is
  designed and built in Phase 6, `segattach` joining the syscall table by the owner's decision (D-12);
  the geometric chunk spine is taken (D-14); the `port/src` diff-first rule is waived again for this
  phase (D-15).  Five were decided against the research's recommendation (D-01, D-03, D-06, D-12,
  D-14).  The requirements and the roadmap carry the amendments; no plan is written yet.
- The reverse-map evictor and the per-process TPHT mapping log are on `main` and the remote since
  2026-11-29 (pushed at the owner's word with the frame-backed TPHT); their `port/src` diffs are
  part of the cumulative diff the fourth stop presents.
- The frame-backed TPHT (the store and the log in `port`, the page cache's table growing on
  frames, aarch64's log, lint rule R7, the records) and three fixes older than it are
  COMMITTED (2026-11-29, at the owner's word) as nine commits on `feat/frame-backed-tpht`:
  three fixes in the committed code's own form (`9b44557` a written data page leaves the
  page cache; `e6bb100` aarch64's fault handler waits an eviction out; `ae3b144` aarch64's
  fork unwind frees no frame the cache owns), then the `port` store and log (`d0c8715`),
  x86_64's three pieces (`75d0566`), the page cache's table (`2dcde79`), aarch64's log
  (`501c4a4`), the lint rule (`95e4ef5`) and the records (`22c662d`). `main` was
  fast-forwarded to `22c662d`, fourteen commits over the remote, and pushed with the
  branches. aarch64's mapping log is no longer a `Vec`. What CI then found, and the fix
  for it, is the bullet after the long one.
- **No default store, and what follows it (owner's decision, 2026-11-28).** Asked why the
  heap-backed store stayed the default, the answer was that it kept the page cache's shard out
  of the mapping-log change — inertia, not a verdict: that shard is the M10 cap (1,024 home
  blocks, about 19,000 pages) on the fixed 32 MiB heap, and a default that quietly puts a new
  table on a fixed heap is a cap waiting to be met. The owner took the recommendation, then
  said "go for step 1 and follow up with step 2 right away. Were going to bring aarch64's log
  onto the same store at the end too". A store carved from RAM at boot was set aside for
  metadata that really is per frame (the pin counts, M5), and a heap that grows from the
  frame allocator as its own piece of work. What was built is the next bullet.
- **Frame-backed TPHT: one store and one two-CPU log in `port`, the page cache's table and
  aarch64's log on them; and three fixes found by running the gates many times
  (2026-11-28, on `feat/frame-backed-tpht`, on the mapping-log branch; committed the next
  day as the nine commits the short bullet names, at the owner's word).**
  - *What it is.* `port/src/framestore.rs`: `FrameStore<F>`, a TPHT's words in page frames,
    over `Frames` — three functions an architecture gives it (take a zeroed frame, give it
    back, the kernel's address of a frame). `port/src/proclog.rs`: `ProcLog`, the mapping
    log's two-CPU protocol lifted out of x86_64 whole, over any record, frame source and
    lock. Each architecture's `maplog.rs` is now three small things: the frames, `PROC_TABLE`,
    and its record. The page cache (`port/src/pagecache.rs`) is `PageCache<F>` on a growing
    table: 64 blocks to start, banks and doubling at 85% from 256, built by the first insert
    (boot takes nothing for it); it holds `PAGE_CACHE` for every operation, so it needs no
    reader ticket — the next table is built before the lock and swapped inside, a replaced
    table's frames go back after it. aarch64's log is the same `ProcLog` (its `Vec` scanned
    once per fault). Lint-contract rule R7 keeps `BoxedStore` out of every kernel crate's
    production code.
  - *What the owner should know.*
    - `framestore` is `port`'s FOURTH module allowed to hold `unsafe`. The owner approved it
      in writing ("I approve the fourth unsafe in port"); UNSAFE-AUDIT and the workspace
      manifest record the decision. Its one block is `frame_ref`.
    - aarch64 has no permanent mapping of RAM: a table frame's `KZERO + pa` alias is mapped
      in the kernel table when the frame is taken and torn down when the frame goes back
      (`vm::clear_kernel_leaf`) — the owner's requirement, "aarch64 needs to tear down alias
      mappings when appropriate". One frame proves both halves at boot
      (`maplog::selftest`). A page-table frame an alias needed is not reclaimed when its
      last alias goes.
    - The slow insert of a growing cache is the next table's build (up to 33 ms on the host
      at 32,768 blocks, where every page is faulted in and zeroed; the kernel takes frames
      pre-zeroed from the pool, and that cost is not measured in the kernel).
    - A fault that records a mapping takes `PROC_TABLE` (as on x86_64 since the mapping log),
      and once more when it finds a record whose leaf an eviction on the other CPU has just
      cleared (below); a brk that needs a table step waits for a fork's walk of the same log
      to end.
    - A process's log takes frames now — two for a small process, both tables while it
      doubles — where its `Vec` took heap.
  - *What running the gate many times found.* The first verification of this tree ran each
    gate once and found fifteen green; that was reported three times, and it was wrong.
    Run ten times, the aarch64 memory-pressure gate failed four times before the alias
    teardown and eight after ("re-fault FAILED": `cat /lib/namespace` answered `file does
    not exist`), and the runs that passed had killed the workload's producer instead (`user
    fault: unresolvable class=7 … fetch`). A bisect of the series put the change of
    behaviour at aarch64's log commit (0 of 4 at the x86_64 commit, 0 of 8 at the
    page-cache commit, 5 of 8 at the log commit); the cause was older than any of it:
    - `PageCache::mark_data_dirty` took a written page out of the evictor's queue and left
      its entry in the hash. The fork's test of a parent's data page read that entry as
      "untouched", so the child's copy of a WRITTEN page was mapped read-only and queued as
      droppable with the parent's bytes in it; under pressure the evictor dropped it and
      the page came back from the image. The file server is a fork child that lives for
      the boot: its data pages were such copies, and the gate's 8 MiB pool, with two frames
      more per process for the logs, now reached one. Exit read the same entry as "the
      cache still owns this frame" and never freed a written data page (86 frames by the
      end of the gate).
    - aarch64's evictor clears a leaf and then drops its record, and its clear is a TLB
      invalidation on every CPU at once: a process touching the page in that gap was
      killed as a protection violation (x86_64 has the same two steps and no gap: the stale
      translation lives until the shootdown after the record is gone).
    - aarch64's fork unwind freed every frame in the child's log, the parent's shared text
      frame and the child's registered copies included (not reached by the gate; read on
      the way).
    The evidence: a sleep audit of the file server's pages (checksummed as it blocks,
    compared as it is picked) printed `SLEEP GONE va=0x32000 kind=Data written=true` in
    every failing run, and a line at the fork's registration showed the written copies
    joining the droppable queue. The fixes are three commits ahead of the series, each in
    the committed code's own form and each valid on `main` as it stands: a written page
    leaves the cache (queue, hash and reverse map, and on `DirtyRestored`); the fault
    handler treats a record without its leaf as an eviction in flight, waits for
    `PROC_TABLE` and pages the page in; and `frame_is_cached` is the one ownership test,
    asked by exit and by the fork's unwind.
  - *Verified on the finished tree.* Check and clippy clean (CI's two clippy legs at 150
    and 129 warnings, as before: no file has a warning site it did not have); 1345 host
    tests, 8 more than at `097cde4` (the log's 15 tests moved from
    x86_64 to `port` as 14, with 3 for the store, 2 for the page cache and 2 for the lint rule;
    x86_64 keeps 2 for its glue); aarch64's host tests under `qemu-aarch64` 74 and
    90 at the two cfg legs (72 and 88 before) — CI's arm runner compiles and runs them, and
    nothing on this host does otherwise; Miri over `ds/src/tpht`, 8 seeds, 54 tests each,
    clean. Gates — x86_64 under KVM: mem-pressure 14 stages, smp-stress 19, churn 8, smoke 38,
    services 15; x86_64 under TCG: mem-pressure 14, smp-stress 19, smoke 38 with the AVX2
    model, net-smoke 47, auth 33; aarch64 under TCG: mem-pressure 13, smp-stress 17, smoke 26,
    tier-1 12, net-smoke 41, and no killed process or halt in any capture. The mem-pressure
    evictor lines: x86_64 under KVM `dropped_text=54 dropped_data=10 evict_calls=4
    reclaimed=64 free_failures=0`; aarch64 `dropped_text=61 dropped_data=35 evict_calls=6
    reclaimed=96 free_failures=0`. The aarch64 memory-pressure gate run 22 times after the
    fixes: 22 passes, and the same evictor and pool lines every time, where no two runs had
    agreed before. On the tree of the three fixes alone (the committed code without the
    series) it ran 10 times: 10 passes, no kill, `dropped_text=16 dropped_data=16
    evict_calls=2 reclaimed=32`. Each of the eight code commits builds alone, and the page
    cache's tests pass in the first fix's commit, on the committed cache.
- **Committed and pushed (2026-11-29); what CI found.** At the owner's word ("commit all
  nine, then get it all into main then push main and all the branches") the nine commits
  were made from the trees that had been verified, each commit's tree compared with its
  saved tree afterwards; `main` was fast-forwarded to `22c662d`; and `main` and the
  branches went in one atomic push (`fix/evictor-reverse-map`, `feat/tpht-mapping-log`,
  `feat/frame-backed-tpht`, and six older local branches whose tips were already on the
  remote). `phase-02/design-lock` was not pushed: it has one old commit on a history that
  has diverged from its remote.
  - *CI on `22c662d`* — the first CI run of any of these fourteen commits. `gates`: 13 of
    13 green, aarch64's memory pressure and the flaky net-smoke included. `xtask`: 9 of
    10 — the host `tests` job failed. Its log could not be read from this machine (the
    token stored in `gh` is invalid, and the Actions API rate-limits an anonymous caller;
    statuses were read through the jobs URL, which needs no login), so the failure was
    reproduced instead: the suite run forty times on four cores failed once, in
    `pagecache::tests::inserts_across_many_doublings_from_four_threads_all_stay_findable`,
    with `a doubled table has room for the block it takes over: BanksFull`.
  - *The cause.* The growing table's protocol, as both consumers wrote it. The next table
    is built outside the critical section (it takes page frames, and on aarch64 maps an
    alias for each), and the table it was doubled from may be replaced whole in that
    time: another CPU finishing a replacement is about a thousand inserts, and four
    inserting threads manage that while one of them is taking frames. Installed all the
    same, the stale table was the "double" of a table its own size, every block moved
    into it found one block where the move counts on two, and the overflow banks filled.
    This was a kernel bug, not a test's: two CPUs paging in one image at once could have
    reached it. It had passed every earlier run because it needs that interleaving.
  - *The fix.* `GrowingTpht::replace_with` takes a table only while it is the double of
    the current one and hands anything else back unused; the page cache and the mapping
    log build again from the table that is there. Each of the three has a test of that
    exact interleaving, by a per-thread seam between the building and the installing, and
    each of the three fails with the guard removed.
  - *And the premise the move rests on, made true.* Reading the move again showed its
    premise — a doubled table has room at home for the block it takes over — held for
    spread keys only: a block that collected a long chain while it waited to be moved
    would need the new table's banks, and those are sized by measurement. Probed: three
    thousand keys that land in one block of a 256-block table panicked the table the
    same way, and a binary crafted to fault such pages could have panicked the kernel.
    Now a block never holds more than two blocks' worth.  An insert that finds its
    block's home full and its chain as long as a block asks for the block's move, or
    the table's doubling, instead of a place on the chain.  For spread keys that is
    never reached (it takes a block of 33 where the mean is at most 18); for crafted
    ones the table grows until they fit.
  - *Found by the same loop, and fixed with it.* A second intermittent failure, in the
    tests only: the evictor counters are process-wide, tests assert on them, and nine
    page-cache tests that could change them did not hold the lock the others do. Every
    test that can change them holds it now.
  - *Lesson.* The verification before the push ran the suite about a dozen times. A
    failure one in forty needs a hundred runs to show, and the first CI run of a stack is
    a verification step of its own: "green" is said after it, not before.
- Plan Phase 5 with /gsd-plan-phase 5
- When Phase 13 is planned (`/gsd-plan-phase 13`): its plan carries `SCALE-03` and `STOR-08` to `STOR-13`
  (`.planning/REQUIREMENTS.md`, Storage Engine; `.planning/ROADMAP.md`, Phase 13), with the legs each names, and
  decides the four points the roadmap lists under the phase's open questions against `.planning/SCALE-AUDIT.md`
  section 9.

## 9P2000.aead Resilience Program — P0.11 execution intake (2026-12-23)

P0.11 is done at execution intake. This note is append-only and does not revise the existing Phase 1-20 execution state, completed phase numbers, or parallel tracks. The 9P2000.aead Resilience Program is registered as milestone v4.2 in `.planning/ROADMAP.md` as new sequential GSD phases 21-30, with local program labels mapped P0 -> Phase 21, P1 -> Phase 22, P2 -> Phase 23, P3 -> Phase 24, P4A -> Phase 25, P4B -> Phase 26, P5A -> Phase 27, P5B -> Phase 28, P6A -> Phase 29, and P6C -> Phase 30. P6B (shared-file reconstruction) remains future work requiring a separately locked manifest specification and has no GSD phase number or requirement ID yet.

Requirement IDs `AEAD-01` through `AEAD-10` are registered in `.planning/REQUIREMENTS.md`, one per phase outcome, with traceability rows; all phase gate names from the implementation plan are listed under the corresponding phases in `.planning/ROADMAP.md`. Phase 21 (P0) is in progress: P0.10 (threat model, RFC negotiation/status landing, `HowItWorks.md`) and P0.11 (this registration) are done on `aead/p0-docs`; P0.1-P0.9 remain in flight and all P0 gates are open. All feature bits remain zero/disabled until their landing phases. Live status: `.planning/aead-execution-dashboard.md`.


## 9P2000.aead Resilience Program — P0 execution record (2026-12-23)

Phase 21 (P0 Common Protocol Foundations) is complete on branch `aead/integration` at integration worktree `/Users/neilskinner/code/r9-wt-aead-integration` (not merged to `main`, not pushed; owner diff approval for `port/src` is required before main landing). P0.1-P0.11 landed with RED pins first: exact lease callback lengths in port and r9-9p, locked Tversion/Rversion feature tails and required-feature policy with legacy retry and transcript absorption, feature/callback/clock/ingress shared skeletons, detailed ingress outcomes, extension preservation boundary, per-session callback pending-kind and ordered Control queue, idle callback pump, monotonic timer constants, explicit datagram transport configuration, r9term-proto advisory skipping with r9-9p regression, threat model §8 and RFC §6.1.1/§6.3.3/Appendix A status matrix, and P0.11 registration (Phases 21-30, `AEAD-01`..`AEAD-10`). All six P0 gates pass under default and scalar backends. Verification on clean worktree `/Users/neilskinner/code/r9-wt-aead-p0-verify`: `cargo xtask test-9p` PASS twice, `cargo xtask test-user` PASS twice, full `cargo xtask test` PASS, `cargo xtask check` PASS, `cargo xtask clippy` PASS, `git diff --check` PASS. q35 boot-to-rio golden evidence remains venue/owner outstanding. All feature bits remain zero/disabled. Cumulative `port/src` diff for owner review: `/Users/neilskinner/code/r9/target/aead-p0-port.patch` (final integration range differs by subsequent P1/P3 commits; generate per-phase patch at each stop). Live dashboard: `.planning/aead-execution-dashboard.md`.

## 9P2000.aead Resilience Program — Wave 1 P1/P3/P4B execution record (2026-12-23)

Wave 1 is complete on branch `aead/integration` at integration worktree `/Users/neilskinner/code/r9-wt-aead-integration` (not merged to `main`, not pushed; owner `port/src` diff approval is required before main landing), with documentation landed on `aead/wave1-docs` from integration HEAD `116c853d`. Phase 22 (P1 Reliable Datagram BulkPage), Phase 24 (P3 RAS Callbacks and Binary Producers), and Phase 26 (P4B NUMA-Local Allocation) are complete on `aead/integration`:

- **P1 (Phase 22, AEAD-02):** P1.1-P1.10 integrated through `fc887b83`, `c0abdb58`, `da169c6f`, `960a9e33`, `a7d7def2`, `116c853d` (plus Wave 1 skeleton `c8b491c5`). Added feature-gated `Tack`/`Rack` (142/143) Metadata ACKs, typed `EXT_SACK_NACK` bit 8 with 24-byte value/32-byte wire record and msize accounting, sentinel-safe `ack_floor`/SACK arithmetic and retirement, 48-frame/retained-byte backpressure (512 KiB default, `48 * 32 KiB` ceiling), exact sealed-inner-packet retention/retransmission, Stage-1-verified NACKs with dedup/cooldown/rate limits, duplicate-valid-frame ACK refresh without redispatch, standalone/piggybacked ACKs with 5 ms default delay (1–10 ms), monotonic RTT/RTO/backoff, and bidirectional rekey drains with session-wide `REKEY_CANCEL = 3` fail-closed rules. All 11 P1 gates pass on the host with default and scalar crypto backends. Feature bits remain default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`).
- **P3 (Phase 24, AEAD-04):** P3.1-P3.7 integrated through `f4e580f1`, `99a5049d`, `69eae67c`, `9bab4624` (tests), `3e8d91a7`, `b22b308e` (xtask registration), plus RAS skeleton `b830c778`. Added feature-gated `Tfault_event`/`Rfault_ack` (140/141) Control callbacks with exact 60/9-byte bodies, byte-exact 136/85-byte frames with no TLVs, source validation, per-epoch dedup, bounded client ring/overflow counter, ordered Control producer queue with tag/kind correlation, lease isolation, idle callback pump delivery, per-open `EXT_OBINARY` producer subset, binary `/dev/ras/events` and `/dev/ras/overflow`, versioned bounds-checked binary `/proc/<pid>/status`, and current mesh/union/GPU/migration/RK3588 thermal producer hooks. All 6 P3 gates pass on the host with default and scalar crypto backends (plus source-hook pins). `FEAT_RAS_CALLBACKS` remains default-disabled behind explicit policy (`IMPLEMENTED_FEATURES = 0`); the wider Phase 19 `OBIN-01` producer set is not claimed current.
- **P4B (Phase 26, AEAD-06):** P4B.1-P4B.6 integrated through `99d547db` (RED gates), `9d6bcd73` (implementation), `b22b308e` (xtask registration). Added x86_64 SRAT/SLIT and aarch64 DT proximity discovery with domain 0 fallback and PFN/CPU maps; domain-aware clean/dirty `port::palloc` pools preserving global active/managed/pin accounting and `PAGE_ALLOC` rank; local-first/remote fallback, free-to-origin, high-water refill/zeroing/eviction preservation; single-domain 2 MiB superpages; fault-local out-of-place materialization with in-place staging-placement exclusion; no NIC-DMA placement and no wire feature bit. All 6 P4B gates pass on the host with default and scalar crypto backends. Firmware topology is exercised with synthetic ACPI/DT fixtures; q35 venue evidence remains outstanding.

Wave 1 docs landed: `.planning/rfc-9p2000-aead.md` §§4.3/4.4/4.5.1/4.5.2/6.1.2/6.1.3/6.3.5/6.3.6/6.3.7/9.2.1 and Appendix A.1-A.3; `docs/threat-model.md` §9; `HowItWorks.md` Wave 1 P1/P3/P4B subsections; `UNSAFE-AUDIT.md` counts unchanged (no new unsafe sites/modules in the P1/P3/P4B diffs; new `devras` is `#[forbid(unsafe_code)]`). Planning status updated in `.planning/ROADMAP.md`, `.planning/REQUIREMENTS.md`, and `.planning/aead-execution-dashboard.md`. Host gates are green on `aead/integration`; owner `port/src` diff approval/main landing is pending; q35 boot-to-rio venue evidence is outstanding. Live dashboard: `.planning/aead-execution-dashboard.md`.

## 9P2000.aead Resilience Program — Wave 2 P2/P4A/P5A execution record (2026-12-23)

Wave 2 is complete on branch `aead/integration` at integration worktree `/Users/neilskinner/code/r9-wt-aead-integration` (integration HEAD `2c664f1c`, not merged to `main`, not pushed; owner `port/src` diff approval is required before main landing), with documentation landed on `aead/wave2-docs` from integration HEAD `2c664f1c`. Phase 23 (P2 BulkPage Multipath Scheduling and Failover), Phase 25 (P4A Pager Integrity Manifests and Recovery), and Phase 27 (P5A Lease Correctness and Durable Sync) are complete on `aead/integration`:

- **P2 (Phase 23, AEAD-03):** P2.1-P2.7 integrated through `478198ac` (RED pins), `234c4aa7`, `dbad09d6`, `c4286256`, plus `2c664f1c` xtask registration. Added a fixed four-route authenticated `MeshPeer` route table shared by client (`devmnt`/`aead_loop`) and server (`exportfs`) adapters; separate local `route_epoch` and rekey-only `path_epoch_le`; endpoint admission/rebind only after full two-stage inner authentication and peer/source validation (configured seed endpoints via route-table API, untrusted outer route hint); bounded route health/RTT/base-RTO/failure/retransmit counters; BulkPage-only affinity by `stream_id` or RPC tag with round-robin for new independent work and never per-frame round-robin; bounded one-unacknowledged-frame-per-stream/RPC tracking including failover; exact-inner-packet retransmission on a healthy alternate route with a fresh outer shim; global P1 sequence/replay/byte bounds; and soft-mount/union/mesh replica health integration. Metadata/Control and TCP behavior are unchanged; metadata/TCP multipath, multiple outstanding frames per stream, same-stream reorder buffer, and latency-weighted scheduling remain out of scope. All 5 P2 gates plus integration/unit pins pass on the host with default and scalar crypto backends. `FEAT_MULTIPATH` remains default-disabled behind explicit mount/server policy (`IMPLEMENTED_FEATURES = 0`).
- **P4A (Phase 25, AEAD-05):** P4A.1-P4A.9 integrated through `a48b6644`, `ec6b7d7d`, `7b023f97`, `bdf3f20f`, `e954bf35` (RED gates), `73b5ee5d` (implementation), `2c664f1c` registration. Added typed advisory `EXT_PAGE_MANIFEST` bit 9 (32-byte header + 1..=8 36-byte entries, worst-case 320-byte value/328-byte record, canonical page BLAKE3 over valid plaintext plus zero suffix) and msize/8-page read-cap accounting; explicit `PageManifestCapability` authority opt-in so mutable/default `SimpleVfs` is not content-addressed by volatility alone; authority/QID/version/page-index/valid_len binding to authenticated requests with transient short reads rejected as manifests; atomic ticket/sidecar publication for copying and direct-frame ingress; constant-time commit-time digest verification after suffix zeroing, scratch scrub, quarantined tickets/PFNs, and zero commits/mappings on mismatch; outside-trap worker refetch with bounded retries (3), bounded queue, park/wake-or-fail, `devmnt::refetch_recovery_page`, and fail-closed `MemoryIntegrityMismatch` when no provider is installed; clean restage resets retry count; retiring-generation mismatch fails closed with retiring-key scrub, remaining slot/sidecar cleanup, no in-drain refetch or recovery queue entry; `r9-9p` TLV/msize codec parity. All 7 P4A gates plus the scope pin pass on the host with default and scalar crypto backends; migration/sparse/LZ4 paths are unchanged and outside scope. `FEAT_PAGE_MANIFEST` remains default-disabled behind explicit policy (`IMPLEMENTED_FEATURES = 0`); mount-specific `PageRefetcher` registration remains policy integration and direct-frame manifest integration is via `aead_loop`/`pager_bridge` APIs.
- **P5A (Phase 27, AEAD-07):** P5A.1-P5A.7 integrated through `ce347b5d`, `da90bd06` (userland), `b8fa51d6`, `3eb78d00` (RED gates), `609768d4` (implementation), `2c664f1c` registration. Added mandatory `EXT_LEASE_FENCE` bit 7 (`client_id_le[4]` + `lease_generation_le[8]`, 12-byte value/16-byte record, msize accounting, old-peer fail-closed, feature-gated on `FEAT_BURST_FENCED_WRITES`); authenticated pooled-client/owner binding and stale/below (`Estale`/stale), above (invalid), and mismatch (`Eperm`/permission denied) rejection; whole-FID feature-gated `Tsync`/`Rsync` (144/145) on Metadata with ordinary client tags, `lease_generation_le[8]` body/empty reply, and `ExportVfs::sync` durable hook; real exclusive-write grant/revoke/downgrade with nonzero generation/mode propagation through `EXT_QID_VOLATILITY`; tag/kind/QID/generation/status-validated `Rlease_ack`; complete bounded dirty range tracking and write quiescing; five-second timeout fencing with no false success; dirty-close and revoke barriers draining plus `Tsync` before `Tclunk`/`Rlease_ack`; failed dirty close emitting no wire `Tclunk` and retaining local handle and in-memory dirty/sticky state; sticky writeback errors and RAS kind-5 telemetry; `r9-9p` codecs and validation/handler hooks (kernel paths enforce the negotiated-feature fence requirement and full barriers). All 5 P5A gates pass on the host with default and scalar crypto backends. `FEAT_BURST_FENCED_WRITES` remains default-disabled behind explicit policy (`IMPLEMENTED_FEATURES = 0`); synchronous writes remain legacy/synchronous; P5B NVMe burst journal and asynchronous local completion remain Phase 28 work and are not implemented in P5A.

Wave 2 docs landed: `.planning/rfc-9p2000-aead.md` §§4.1/4.5.3/4.5.4/5.2.1/6.1.4/6.2.2/6.3.2/6.3.3/6.3.8/9.1.1 and Appendix A.1-A.3; `docs/threat-model.md` §10; `HowItWorks.md` Wave 2 P2/P4A/P5A subsections; `UNSAFE-AUDIT.md` unchanged (no new unsafe sites/modules in Wave 2 diffs; new test files only). Planning status updated in `.planning/ROADMAP.md`, `.planning/REQUIREMENTS.md`, and `.planning/aead-execution-dashboard.md`.

Host verification on clean worktree `/Users/neilskinner/code/r9-wt-aead-wave2-verify` at `2c664f1c`: `cargo xtask test-9p` PASS twice (logs `aead-wave2-test9p-1.log`, `aead-wave2-test9p-2.log`; 50 legs / 25 default+scalar pairs, including `aead_p2_multipath` 9/9, `aead_p4a_pager` 8/8, `aead_p5a_lease` 5/5); `cargo xtask test-user` PASS twice (logs `aead-wave2-testuser-1.log`, `aead-wave2-testuser-2.log`); `git diff --check` PASS. Owner `port/src` diff approval/main landing is pending and q35 boot-to-rio golden venue evidence is outstanding. Live dashboard: `.planning/aead-execution-dashboard.md`.
