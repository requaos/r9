# Plan 06-01 — the Rust `factotum` replacing Harvey's `hfactotum` (`USER-05`): summary

**Status (2026-12-08).**  Built and verified on the branch
`plan-06-01-factotum` over `main` at `2dd55ae` (`origin/main` = `2dd55ae`):
four implementation commits (`28197eb` to `286887b`) plus these records, touching
**no kernel byte** (`git diff 2dd55ae..286887b -- port/ x86_64/ aarch64/ riscv64/ crypto/ ds/`
is empty).  Landed and pushed the same day at the owner's word (below).
`aarch64` stays on Harvey's C binary until plan `09-14` brings `libstd_r9` to `aarch64`;
`USER-05` stays unticked until then (the owner's word).

**Landed (2026-12-08).**  At the owner's word ("land factotum branch onto main and push"): `main`
fast-forwarded cleanly from `2dd55ae` to `afdfa67` — all five commits (`28197eb` to `afdfa67`)
keeping their hashes, zero kernel bytes changed — and pushed to `origin/main`
with these landing records.  By the owner's word the landing pass (`verify-all.sh`)
is not run at this landing: it runs "after the four Phase 13 deferred kernel fixes
land", whose landing and push are the owner's standing word ("Don't ask for my
approval to land the four deferred kernel fixes into main and pushing").  What stands
for the landed tip: every commit checked from a clean worktree (the table below), the
eight live gates on `286887b` (`s4-clean/verdict.txt`: `cargo xtask gate` KVM 210 s and
TCG 218 s, `auth` 60 s, `services` 27 s, `tier1` 12 s,
`smoke` 78 s, `std` 162 s KVM and 262 s TCG, 340 stages each), and
the records commit `afdfa67` alone from a clean worktree (`cargo xtask check` rc=0, the host
suite 1824/0/4, clippy IDENTICAL ×4; it changes no byte a gate builds).  `USER-05` stays
unticked until `aarch64` (the owner: "Leave `USER-05` unticked until `aarch64`").

**The landing pass ran (2026-12-08).**  By that standing word the six
deferred kernel fixes landed and pushed the same day
(`13-01-DEFERRED-SUMMARY.md` in Phase 13's directory), and `verify-all.sh`
ran on the tip that carries plan 06-01 and them, `aed9471` — from the clean
worktree `wt-land-1301`, the clippy baseline at `2e47428`: 8 of 8 commits
checked and built four ways, clippy's warning sets the base's on the four
legs, the host suite 1841 passed, 0 failed, 4 ignored, aarch64's host tests
125 and 148, both boot tests, the quick gate under KVM (186 s) and TCG
(190 s), the std gate's 340 stages under KVM and TCG, and the 16 flake gates —
the three storage gates among them (boot-r9-sd-x64 58 s,
boot-r9-sd-high-frames-x64 58 s, boot-r9-sd 1 min 52 s).  The quick gate is
the `cpu` image's — its Rust factotum and its live `drawterm` session — and
`auth`, `services` and `tier1` are three of the flake gates.  CI on
`aed9471`, read 2026-12-09 00:24 UTC: `xtask` 10 of 10 green and `gates` 24
of 25 — RED, `boot-r9-std-x64` (`gates`, failure): its failing step took 20
min 36 s, where the whole job took 16 min 15 s, green, on `2e47428`; the
job's log is not readable from this host, so the stage is not named.  Here
the same gate is green at this tip under KVM and TCG in the pass, and 3 runs
of the std gate under TCG with the gate's processes pinned to 8-11 of this
host's cpus (332 s to 334 s each, the build included), all green; 50 runs of
`/bin/srvtest` in one guest under TCG with the gate's processes pinned to
8,9 of this host's cpus (the gate's venue set first, a fresh ramfs on /tmp
before each run; the slowest 4761 ms from the typed line to its verdict),
the 28 checks each and the server's read returning every time.  A reading
from the timings alone, to check against that log: the job took 20 min 52 s
here and 16 min 15 s, green, on `2e47428` — 4 min 37 s longer — and in the
driver the stages from the service leg's banner to its end, and the factotum
leg's twelve checks after it, wait under a timeout of 300 s; every other
stage under 600, 120 or 30.  CI's next run, on `0513a9a`, was green
(35 of 35); what reproduces here is another stage, the exit
sweep's, under host contention (`13-01-DEFERRED-SUMMARY.md`, "CI's second
run").

## Commits on `plan-06-01-factotum` (over `main` at `2dd55ae`)

1. **`28197eb`** — *feat(user,xtask): `factotum` crypto and wire codecs, oracle-pinned against Harvey's C, and `r9-replaced:` in `compare_members` (plan 06-01, step 1)*
   Extended `xtask/src/image.rs::compare_members` so a `source = "rust"` entry
   with `replaces` swapping an existing Harvey reference binary passes when
   file kind (`is_dir`) and mode match, reporting `r9-replaced:` (with unit
   tests, RED first); added `"factotum"` to `xtask/src/testuser.rs::USER_CORES`;
   created `sys/src/libstd_r9/examples/factotum/` (`#![forbid(unsafe_code)]`,
   zero crates.io dependencies) with `des.rs` (FIPS 46-3 DES, `des56to64`,
   Plan 9 7-byte-stride overlapping `encrypt`/`decrypt`, `passtokey`), `cap.rs`
   (SHA-1, HMAC-SHA1, Plan 9 `enc64`, `mkcap`), `wire.rs` (`Ticketreq`, `Ticket`,
   `Authenticator`, `AuthInfo`, `Nvrsafe` + `nvcsum`), `ndb.rs` (`/net/cs` and
   `/lib/ndb/local` auth-server lookup), and golden vectors in
   `tests/donor_crypto.txt`.
2. **`bf65365`** — *feat(user): `factotum` core state machine and 9P filesystem, oracle-pinned against Harvey's C (plan 06-01, step 2)*
   Added the pure `#![forbid(unsafe_code)]` factotum state machine and 9P2000
   server over `r9_9p::Handler` and an injectable `Env` trait: `attr.rs` (Plan 9
   attribute parser, `AttrDefault` matching, alternating split-merge sort,
   donor `%q` quoting), `env.rs`, `keyring.rs` (masked `ctl` formatting,
   `delkey`, `owner=` visibility, disabled-key tracking), `proto/{pass,p9sk1,p9any}.rs`
   (`p9any` server v1 + client v1/v2, `p9sk1` client/server/`speakfor`/`mkserverticket`
   fallback, `pass`), `rpc.rs` (`FsState`, `LogBuf`, exact donor verbs), `fs.rs`
   (`/` -> `factotum/{confirm,needkey,ctl,rpc,proto,log}` with donor Qids,
   modes, `DMEXCL`, and streaming offset handling), and 512 golden protocol
   vectors in `tests/donor_proto.txt`.
3. **`84c0ce9`** — *feat(user,gates): `factotum` r9 shell, `factotumtest`, and std gate leg 4l (plan 06-01, step 3)*
   Added the thin r9 shell `examples/factotum/src/main.rs` (one `unsafe` block
   calling `std::os::r9::fork` while single-threaded; CLI flags via
   `r9_cmdlib::ArgParser`, `-S` NVRAM, `-u` hostowner, `/srv/<svc>` `0666 |
   OCEXEC | ORCLOSE`, `RFNAMEG | RFNOTEG`, `#p/<pid>/ctl` `private`/`noswap`,
   parent `mount(..., MBEFORE, "")` before exit 0), `#![forbid(unsafe_code)]`
   `examples/factotumtest/` (12 live checks over r9 9P, loopback TCP mock
   `authsrv`, and `#¤/caphash` -> `#¤/capuse` uid transition), staged both in
   `xtask/manifests/amd64/chain.toml` (19th & 20th r9-built members), and wired
   leg 4l in `gates/x86_64/std-r9.expect` (+17 stages, 323 -> 340) and
   `nix/gates/std-r9-x64.sh`.
4. **`286887b`** — *feat(images): replace Harvey's `hfactotum` with r9's Rust `factotum` across all four x86_64 manifests (plan 06-01, step 4)*
   Swapped `/amd64/bin/hfactotum` in all four x86_64 manifests that ship
   `factotum` (`xtask/manifests/amd64/{cpu,auth,services,tier}.toml`) from
   Harvey's C binary to `source = "rust"`, `from = "target/std/x86_64/factotum.elf"`,
   `replaces = "amd64/bin/auth/factotum"`.

## Donor behaviour pinned by the host oracles and live boots

1. **`pass.c` phase names (`bf65365`).**  Harvey's `pass.c` defines
   `phasenames[HavePass]` but never assigns `fss->phasename` or `fss->maxphase`
   in `passinit`, so a `write` on `pass` returns
   `"phase protocol phase error: write in state 0"`.  Caught on the first Step 2
   oracle pass and matched verbatim.
2. **Attribute quoting and `matchattr` (`bf65365`).**  Harvey's `factotum` calls
   `quotefmtinstall()` without `doquote = needsrcquote`, so `%q` uses plain
   `r9_cmdlib::quote`; `matchattr` treats `role` and `disabled` as `AttrDefault`
   (a key without `role=` matches `role=server`, `role=client`, and
   `role=speakfor`, while an explicit `role=client` refuses `role=server`).
3. **Log line truncation boundary (`bf65365`).**  Harvey's `log.c:30` pre-decrements
   `--n` during its UTF-8 continuation scan before appending `"...\n"`, trimming
   one extra ASCII byte; matched in `LogBuf::read_one` and verified by `LOG_R`.
4. **Whole-line `ctl` reads vs `std::fs::read_to_string` (`84c0ce9`).**  Harvey's
   `keylist` (`fs.c:473`) requires `line.len() + 1 <= count` (room for a NUL) or
   returns 0 bytes (EOF).  Because `/mnt/factotum/ctl` reports `stat.length == 0`,
   Rust's `std::fs::read_to_string` probes with a 32-byte buffer and receives EOF
   for any key line longer than 31 bytes, whereas Plan 9 `cat` and `Biobuf` read
   8 KiB at a time.  `factotumtest` reads `ctl` with a 4 KiB buffer matching `cat`.
5. **Oracle coverage boundary & `hmac_sha1` long keys (`28197eb`, `bf65365`).**
   The Step 1 C oracle compiled 14 verbatim Harvey C files (`oracle/donor/`)
   plus `convAI2M` in `harness.c`; for `hmac_sha1` Harvey's `hmac_x` returns
   `nil` when `klen > 64`, so the oracle tests `klen <= 64` while `cap::hmac_sha1`
   follows RFC 2104 (and `port/src/hmacsha1.rs`), pinned by RFC 2202 cases 6
   and 7 (`mkcap` uses a 28-byte key).  The Step 2 C oracle compiled 23 verbatim
   Harvey C files plus `dat.h` under `target/ap-debug/p6-01/oracle-proto/donor/`
   (`attr.c`, `rpc.c`, `p9any.c`, `p9sk1.c`, `pass.c`, `log.c`, `confirm.c`,
   `tokenize.c`, `util.c`, plus `libauthsrv`/`libsec`/`libc` codecs) together
   with `fs.c`'s `readlist`/`keylist`/`protolist` helpers in `harness.c`.  The
   `FactotumFs` `r9_9p::Handler` layer itself was verified by Rust unit tests
   through `r9_9p::serve` (`src/fs.rs`) and live through r9's `devmnt` in
   `factotumtest` and all four swapped x86_64 images.
6. **One-off host test flake during Step 2 clean verification (`bf65365`).**
   `x86_64::sharedseg::tests::two_holders_find_one_frame_at_a_page`
   (`x86_64/src/sharedseg.rs:2073`) failed once (`Some(2)` vs `None`) on clean
   `bf65365`, then passed (`1824/0`) on immediate rerun and in all subsequent clean
   verifications; zero kernel bytes were touched by this plan.

## Host oracles against Harvey's C as compiled (`/home/req/code/harvey` @ `c697666`)

- **Crypto and wire oracle (`28197eb`, `target/ap-debug/p6-01/oracle/mut-s1.out`):**
  **140,920 cases, 0 differences** (`P: 20,013`, `K: 15,061`, `B: 15,000`,
  `E: 28,940`, `T: 15,000`, `R: 10,000`, `A: 10,000`, `N: 6,950`, `U: 6,950`,
  `H: 8,006`, `I: 5,000`).  Golden vectors kept in
  `sys/src/libstd_r9/examples/factotum/tests/donor_crypto.txt`.
- **Protocol, attribute and RPC oracle (`bf65365`, `target/ap-debug/p6-01/oracle-proto/compare-final.out`):**
  **22,094 commands, 0 differences** (`ATTR_PARSE: 4,011`, `ATTR_SORT: 3,511`,
  `ATTR_SET: 3,536`, `ATTR_MATCH: 4,036`, `RESET: 317`, `CTL_W: 904`, `CTL_R: 310`,
  `FID_OPEN: 637`, `RPC_R: 1,119`, `RPC_W: 2,117`, `FID_CLOSE: 2`, `AS_ADD: 576`,
  `RELAY: 984`, `AS_ONLINE: 1`, `RELAY_CORRUPT: 14`, `LOG_R: 6`, `CONFIRM_W: 6`,
  `NEEDKEY_W: 3`, `PROTO_R: 4`).  512 golden rows kept in
  `sys/src/libstd_r9/examples/factotum/tests/donor_proto.txt`.

## Verification (every commit from a clean worktree, `wt-land-1301`)

| Commit | `xtask check` | `xtask test` (`passed/failed`) | Clippy (4 legs vs `2dd55ae`) | Live guest gates & image checks |
|---|---|---|---|---|
| `28197eb` (S1) | rc=0 | 1817/0 | IDENTICAL ×4 | crypto/wire oracle 140,920/0; 5 mutations caught |
| `bf65365` (S2) | rc=0 | 1824/0 (after 1 `sharedseg` flake) | IDENTICAL ×4 | protocol/RPC oracle 22,094/0; 5 mutations caught |
| `84c0ce9` (S3) | rc=0 | 1824/0 | IDENTICAL ×4 | `boot-r9-std-x64` KVM (340 stages) & TCG (340 stages), 12/12 `factotumtest`; `exit-before-mount` mutation caught RED |
| `286887b` (S4, tip) | rc=0 | 1824/0 | IDENTICAL ×4 | `--compare-reference` 4/4 (`cpu` 4442, `auth` 95, `services` 4517, `tier` 91, each `r9-replaced: amd64/bin/hfactotum`); `cargo xtask gate` KVM (210 s) & TCG (218 s) — real `drawterm` (`p9 rc4_256 sha1`) -> `cpu -R` -> Rust `factotum` -> `rio` + `-G` control; `boot-r9-auth-x64` (60 s); `boot-r9-services-x64` (27 s); `boot-r9-tier1-x64` (12 s); `boot-r9-smoke-x64` (78 s); `boot-r9-std-x64` KVM (340 stages, 162 s) & TCG (340 stages, 262 s); 2 live-gate mutations caught RED |

- **`test-user` (inside `cargo xtask test`):** `cmdlib` 21 (0.00 s), `rhello` 8 + shell (0.00 s), `wc` 14 + shell (0.00 s), `r9-9p` 48 (0.01 s), `factotum` 19 (0.01 s) — well under the 1.0 s budget.
- **Mutations caught (13 total, every one applied, SHA-256 verified changed, rebuilt, caught failing, restored cleanly; `06-01-RED.log`):** 5 Step 1 crypto/wire mutations; 5 Step 2 core/9P mutations; 1 Step 3 guest mutation (`exit-before-mount`); 2 Step 4 live-gate mutations (`p9sk1` server authenticator corruption failing `drawterm` gate, malformed `ctl` key line failing `auth` gate).
- **Formatting:** `rustfmt --check` across all 18 Rust files touched by `2dd55ae..286887b` adds **0 new hunks** (all 16 new files under `examples/factotum` and `examples/factotumtest` plus `xtask/src/testuser.rs` have 0 hunks; `xtask/src/image.rs` stays at base's 59 hunks / 772 diff lines).
- **Unsafe audit:** 0 kernel bytes touched; 0 overlay files touched (overlay totals remain 82 blocks / 37 fns / 6 impls / 1 extern block); `examples/factotum` core (`src/lib.rs` and all 13 modules) is `#![forbid(unsafe_code)]` (0 sites); `examples/factotumtest` is `#![forbid(unsafe_code)]` (0 sites); `examples/factotum/src/main.rs` holds **1** `unsafe` block (`main.rs:406`, calling `std::os::r9::fork` while single-threaded, documented with `// SAFETY:`).
