# Proposal: mark legacy 9P mounts `untrusted_wire` so RFNOLEGACY containment works

Status: **owner-gated** (kernel change; `port/src` needs approval). The code
is `RFNOLEGACY-mark-kernel.diff`, beside this file. It was applied, verified
(see "Verification") and reverted. Nothing under `port/`, `aarch64/` or
`x86_64/` is committed.

This builds on the exportfs agent's handed-off draft (`01526b35` on
`feat/h20-exportfs-import`). That draft's rule is kept: `#D` ssl is marked
and `#|` pipes are not. This version adds network conversations, closes five
more holes the draft missed (rfork_self, union listing, create, posted chans
at open, a single port-side mount gate), adds host pins for each, and records
full verification.

Scope boundary: `MOUNT-AEAD-PROPOSAL.md` (another agent, not yet merged)
scopes a `mount` entry into 9P2000.aead. This proposal does not overlap with
it. It only makes plain-9P marking and RFNOLEGACY refusal correct.

## 1. Finding (verified at `c8340eb2`)

- The containment predicate fires only on a marked chan:
  `legacy_refused(c) = c.untrusted_wire && current_no_legacy()`
  (`port/src/namec.rs:79-81`). The field is `port/src/dat.rs:128-132`.
- **Nothing in the kernel sets the mark.** Its only writer,
  `legacy_9p::mark_untrusted` (`port/src/legacy_9p.rs:340-342`), is called
  from one test only (`port/tests/legacy_9p_test.rs:160`). The gateway that
  should call it has no live consumer: `DialectDecision::DelegateLegacyGateway`
  (`port/src/exportfs.rs:193-198`, returned at `:509-519`) is matched by no
  caller. `LegacySession` is built only in tests.
- `sys_mount` copies the fd's mark onto the mount root and never computes
  one itself (`aarch64/src/syscall.rs:940-944, :974`;
  `x86_64/src/syscall.rs:944-948, :977`). The copy is therefore always
  `false`.
- Even a marked mount root would unmark itself one step down. devmnt's walk,
  clone, open and create legs each build a fresh `Chan::new` and drop the bit
  (`port/src/devmnt.rs:2296, :2318, :2343, :2449`). Only `Chan::dup` and
  `op_clone` carry it (`dat.rs:347, :380`).
- Holes beside the mark, found while reading the refusal points:
  - `rfork_self(RFNOLEGACY)` (no RFPROC) sets the bit without checking the
    fd group (`aarch64/src/syscall.rs:1917-1919`,
    `x86_64/src/syscall.rs:1849-1851`). The RFPROC path does check it
    (`:1947-1952` / `:1873-1878`). factotum and cpusrv both take the bit this
    way, so a legacy fd held at that moment stays readable and writable.
  - The union directory listing gates the head and reads every member
    (`namec.rs:742-754`). A flagged process could list a legacy member's
    directory even though its walks skip that member (`:682`, `:826`, `:975`).
  - `create_chan` and `create_chan_union` have no gate (`namec.rs:1139`,
    `:1154-1185`). A create inside, or through a union into, a legacy mount
    is not refused.
  - `open_chan` gates the chan it is handed, not the chan the device
    returns (`namec.rs:1001`). devsrv's open returns the posted chan itself
    (`port/src/devsrv.rs:215-219`), so a marked conversation posted in `/srv`
    by an unflagged process reached a flagged opener.

The threat model (`docs/threat-model.md:146`) says that a process under
`rfork(RFNOLEGACY)` "cannot mount, bind, walk, open or inherit a channel that
goes through the legacy gateway; the refusal is `Eperm`". The status column
says "host-tested … not used by a booted kernel". In fact containment never
trips at all, because no chan is ever marked.

## 2. Threat-model mapping

| Threat-model clause | Today | With this diff |
|---|---|---|
| Asset: legacy plaintext stays in the bounce frames (`:72`, `:145`) | unchanged | unchanged |
| Adversary: cleartext legacy peer and the path to it (`:93`) | no link is ever identified as legacy | `#D` ssl and network-conversation mounts are identified at `sys_mount`; gateway chans keep the mark once the gateway is wired |
| RFNOLEGACY cannot **mount** (`:146`) | gate reads a bit that is never set | `legacy_9p::mount_gate` refuses `#D`, `#I` or a marked fd: `mount: permission denied: RFNOLEGACY` |
| cannot **bind** | `pgrp.rs:178-180`, but nothing is marked | same gate; every chan under a legacy mount is now marked |
| cannot **walk** | `namec.rs:562, :626, :660, :682, :742, :768, :781, :826, :873, :955, :975` | same gates. devmnt walk and clone now carry the mark, so a chan held from before the flag is refused too |
| cannot **open** | `namec.rs:1001` (input only) | input, plus the returned chan: devmnt open carries the mark, a posted marked chan is refused, a union listing skips legacy members |
| cannot **inherit** | RFPROC only (`fdgrp.rs:65-67`) | RFPROC and `rfork_self` |
| (not listed, same spirit) cannot **create** in it | no gate | `create_chan` gated; `create_chan_union` skips legacy members |
| "the refusal is `Eperm`" | strings exist | every refusal reads `<op>: permission denied: RFNOLEGACY` (r9 has no errno; the "permission denied" words are Plan 9's Eperm text) |

## 3. The rule

> **A mount is legacy, and every chan reached through it is marked
> `untrusted_wire`, when the 9P transport the kernel can see leaves the host
> without 9P2000.aead.** In practice that is a `#D` ssl session (rc4/sha1,
> keyed by p9any/p9sk1 outside the mesh domain), a network conversation
> (`#I`), or an fd that is already marked. A `#|` pipe is a **local**
> transport and is trusted. Its server is a process on this host, under the
> kernel's own process isolation. 9P2000.aead mounts (`#m` ctl `mount`, built
> by `devmnt::attach` at `mesh.rs:1539` / `aead_loop.rs:1987`) never pass the
> gate and are never marked.

Here is how this maps onto the "local pipes between trusted local processes"
question. Under MESH-ONLY, plain 9P is legacy *on the wire*. A pipe carries
no wire, so the plain 9P2000 framing it speaks between two local processes
exposes nothing to the cleartext-peer adversary that `:93` names. The only
party who sees those bytes is the other local process, and local processes
are outside RFNOLEGACY's adversary. Private memory, noswap and the namespace
handle those instead. Marking the plain-`Tversion` sessions would mark every
local server and cut factotum and every cpusrv session off from `/tmp`,
`/mnt/acme`, rio and `/mnt/term`. That would make the bit unusable.

Propagation, so that the mark survives every way a chan is derived:
- `Chan::dup` and `op_clone` already carry it (`dat.rs:347, :380`). That
  covers fd dup, `#d`, mount-table snapshots, rfork fd and namespace copies,
  `/srv` posting and migration (`migration_wire.rs:629-712` already carries
  `chan_untrusted_wire`).
- New: devmnt `walk_with_deadline`, `clone_chan`, `open` and `create` copy
  the bit from the chan they derive from.
- New: `open_chan` ORs the input chan's bit into the device's result. This is
  belt and braces for devices that hand back another chan.
- Bind and union need no new code. Mount entries hold the marked `to` chan,
  and every union path gates `entry.to`.

## 4. The change (`RFNOLEGACY-mark-kernel.diff`)

1. `port/src/legacy_9p.rs`:
   - `legacy_mount_fd(&Chan)`: true when the chan is marked, `DEV_SSL` or
     `DEV_IP`.
   - `mount_gate(&Chan, no_legacy) -> Result<bool, &str>`: the one decision
     both arches' `sys_mount` share, testable on the host.
2. `aarch64/src/syscall.rs` and `x86_64/src/syscall.rs`:
   - `sys_mount` uses `mount_gate`. The existing `mnt_chan.untrusted_wire =
     legacy_wire` now receives a real value.
   - `rfork_self(RFNOLEGACY)` without `RFCFDG` refuses with
     `rfork: legacy channel` while any fd is marked, matching the RFPROC path.
3. `port/src/devmnt.rs`: the walk, clone, open and create legs carry the bit.
4. `port/src/namec.rs`:
   - `open_chan` carries the bit and refuses a marked result for a flagged
     caller, closing what it opened.
   - A flagged caller's union directory drops marked members, and closes them
     the way `ChainSnap::drop` does. With fewer than two members left, the
     union is dropped.
   - `create_chan` is gated. `create_chan_union` skips marked members and
     answers `create: permission denied: RFNOLEGACY` when only marked members
     could create.
5. Pins (host):
   - `port/tests/legacy_9p_test.rs`:
     - `ssl_and_network_conversations_are_legacy_mounts_and_a_pipe_is_not`:
       `#D` and `#I` are legacy, `#|` is not, marked stays marked; the
       `mount_gate` matrix, including the refusal string.
     - `an_fd_group_holding_a_legacy_chan_is_seen_by_the_rfork_check`.
   - `port/tests/devmnt_test.rs`, with a per-thread flag hook so sibling
     tests stay unflagged:
     - `a_legacy_mark_survives_walk_clone_open_and_the_namespace_walk`: an
       attach-built root (the aead path's shape) is unmarked; a marked root
       carries the mark through walk, clone, open, dup and op_clone, and two
       namec walks below an MAFTER union mount point.
     - `a_flagged_caller_is_refused_a_legacy_mount_at_walk_open_bind_and_create`:
       a union walk into the legacy member is refused with RFNOLEGACY, while
       the local member still answers; walk, open and create from a chan
       held from before the flag are refused; bind of it is refused.
     - `a_flagged_callers_union_listing_skips_the_legacy_member`.
     - `a_flagged_caller_keeps_an_unmarked_mount`: a local server's mount
       walks, opens and reads under the flag.
     - `a_real_pipe_mount_is_trusted_and_stays_unmarked`: a real `#|` pair,
       fversion'd and attached; `mount_gate(pipe, flagged) == Ok(false)`.

`sys_mount` itself and `rfork_self` are arch code and are not host-testable
in isolation. Their decisions are the two port functions pinned above.

## 5. Alternatives considered

| Alternative | Why not |
|---|---|
| A. Mark every session that did not negotiate 9P2000.aead (every plain `Tversion` over any fd) | Marks every local server (§6). factotum loses `/srv` and `/mnt/factotum`'s neighbours; each cpusrv session loses `/mnt/term`, `/tmp` and rio. The bit becomes unusable. |
| B. Taint pipes by provenance (a pipe is legacy if a process holding its far end holds a network conversation) | The kernel cannot tell cpusrv's bridge, which carries aead over TCP and pumps plaintext 9P into a `#|` pair, from a cleartext pump. Both hold a TCP fd and a pipe end. It would mark `/mnt/term` and give false positives everywhere a server also talks to the network (webfs, ftpfs, cs, dns). |
| C. Mark `#I` data chans themselves and refuse a flagged process opening cleartext TCP | Beyond the documented contract (legacy *9P*). It would break ordinary networking in cpusrv sessions (`hget`, `ping`). It is listed as an open question, not adopted. |
| D. `#D` only (the handed-off draft) | Kept, and extended to `#I`. `sys_mount` refuses non-pipe and non-ssl fds today (`aarch64/src/syscall.rs:947-953`), so `#I` marking is latent. Phase 6's wave-1 patch once added `DEV_IP` to that whitelist, though. If it returns, the plain-TCP mount is marked from day one rather than silently trusted. |
| E. A userland opt-in mark (an `MLEGACY` mount flag or a `#|` ctl verb that a pumping tool sets) | Honest tools only. A pumping tool that forgets the flag is invisible. Worth having for a future `srv tcp!…` or `import` that pumps plain 9P into a pipe. It is an ABI addition, so it is left as an open question. |

## 6. Impact

### Existing RFNOLEGACY users

| User | How it takes the bit | Holds or uses | Loses |
|---|---|---|---|
| factotum daemon child (`sys/src/libstd_r9/examples/factotum/src/main.rs:414-418`) | `rfork_self(RFNAMEG\|RFNOTEG\|RFNOLEGACY)` after fork | its `#|` server pipe, `/srv/factotum` posting, `#p/<pid>/ctl`, `#m` mesh rpc | nothing (no `#D`/`#I` mount; the new `rfork_self` check sees only pipe fds) |
| cpusrv session child (`cpusrv/src/namespace_spawn.rs:29`) | `rfork_self(RFNAMEG\|RFENVG\|RFNOTEG\|RFNOLEGACY)` | `/mnt/term` over the bridge's `#|` pair (`gen1_bridge.rs:195-201`), ramfs `/tmp`, rio, acme | a `#D`/`#I` mount from inside the session (Harvey `cpu -R`-style `/mnt/term` over ssl, or `import -E ssl`). That is the intended loss under MESH-ONLY |
| factotumtest `TEST_MMU_RFNOLEGACY` probe (`factotumtest/src/main.rs:547-550`) | `rfork_self(RFNOLEGACY)` twice | no legacy fds | nothing; idempotence holds |
| `r9-nixcfg` `require_no_legacy` (`schema.rs:867`, `emit.rs:101`, wizard default) | services emitted with the bit | per service | whatever `#D`/`#I` mount the service makes; none in the staged set |

Callers without the bit (Harvey `cpu -R`, drawterm-served `/mnt/term`,
`gateprobes` ssl) are untouched. Marks do nothing to an unflagged process.

### Every local 9P server in the tree (all `#|` → unmarked → unchanged)

ramfs (`/tmp`); mntgen (`coreutils/src/cmd/mntgen.rs`); acme (`/mnt/acme`,
the pipe-mounted acme fs, `acme/src/exec.rs:29`); rio (`rio/src/lib.rs`
srv); userland exportfs, including its local in-channel (`H20.4`, local-only
under `exportfs-mesh-notes.md`); the H20.1 `postmountsrv` servers (lib9p);
`srv -e` (`coreutils/src/cmd/srv.rs`; dialing a host is "not in this build");
factotum `/srv/factotum`; cpusrv's `/mnt/term` bridge; boot's bootfs; paqfs;
fossilsrv; enrollsrv; migd; audiomux; jukefs; chat-rs; upas, webfs, ftpfs and
the other nettools servers; init and newns `#s` mounts. Each is a pipe
whose server is a local process, so the rule leaves them trusted.
webfs and ftpfs carry network data but not 9P, so they are outside the
"legacy 9P" contract (see open question 2).

Desktop: rio and acme are 9P over pipes. Under this rule they stay unmarked,
so a flagged process in a desktop session keeps them. The desktop evidence
gate is still listed below, because the diff touches every devmnt walk and
open and every union listing.

## 7. What this still does not cover (stated, not hidden)

- **Userland pumps.** A process can dial cleartext TCP, speak plain 9P, and
  pump the bytes into a `#|` pair that it, or a flagged process, then mounts.
  The kernel cannot see past the pipe. Under MESH-ONLY, no staged tool does
  this. `srv` refuses to dial, nettools `import` reads files and does not
  mount, and exportfs import is deferred to the mesh. A future tool that does
  it needs alternative E, or should go through the aead mount path
  (`MOUNT-AEAD-PROPOSAL.md`).
- **A flagged process speaking 9P itself over `#I`** (for example
  `nettools import` run inside a cpusrv session) is userland bytes on a TCP
  fd, not a kernel chan through a gateway. It is open question 2.
- **The kernel legacy gateway** still needs its attach and walk to call
  `mark_untrusted` once `DelegateLegacyGateway` has a consumer. That wiring
  belongs with the gateway's call site in `mesh.rs`/`exportfs.rs`.

## 8. Verification

The diff was applied to `c8340eb2` on the owner's arm64 Mac, then reverted.
No QEMU and no `nix run .#boot-*` gates were run. The diff stat is 7 files,
+255/-13 (code +78/-13, tests +172).

| Command (`nix develop -c …`) | Result |
|---|---|
| `cargo test -p port --test legacy_9p_test --test devmnt_test` | 7 + 33 passed, 0 failed (the 7 new pins among them) |
| `cargo xtask test` | rc=0: 165 result lines, 3,295 passed, 0 failed, 6 ignored |
| `cargo xtask clippy` | rc=0 |
| `cargo xtask clippy --arch aarch64 --config virtshell` | rc=0 |
| `cargo xtask clippy --arch aarch64 --config virtdesktop` | rc=0 |
| `cargo xtask clippy --arch x86-64 --config q35cpu` | rc=0 |

No clippy warning falls on a changed line. The warnings that do print are
already present at `c8340eb2`. After the revert, `git apply --check` of the
diff is clean.

## 9. Gates before integration (owner runs; not run here)

| Gate | Why |
|---|---|
| arm64 quick pass (`boot-r9-smoke`, tier1) | every devmnt walk, open and create now copies a bit; union listing changed |
| `boot-r9-std-a64` with factotumtest (12 checks incl. `TEST_MMU_RFNOLEGACY`) | factotum's `rfork_self` path now checks the fd group |
| mesh-two-vm | aead mounts must stay unmarked; a cpusrv session must keep `/mnt/term` |
| desktop evidence (H21/H22 cases: rio, acme live-check) | rio and acme are 9P over pipes; flagged children must still reach them |
| x86-64 golden (owner's Linux host) | the x86 `sys_mount` and `rfork_self` edits |

## 10. Open questions for the owner

1. Approve the rule "`#|` is trusted; `#D`, `#I` and marked fds are legacy"?
2. Should RFNOLEGACY also refuse opening cleartext `#I` conversations
   (alternative C)? That would contain in-process plain-9P clients, at the
   cost of ordinary networking in flagged sessions.
3. Add a userland opt-in legacy mark (alternative E) now, or wait until a
   pumping tool exists?
4. Is the union-listing behaviour right? It silently drops legacy members,
   matching the walks, rather than failing the read.
5. Should `docs/threat-model.md:146`'s status cell change from "not used by a
   booted kernel" once this lands? The arch `sys_mount` path is live; only
   the gateway is unwired.
6. Found beside the work, not changed here: `cpusrv/src/namespace_spawn.rs:13, :19`
   names `RFNOLEGACY` as `1 << 15`. The real call uses std's `1 << 18`
   (`namespace_spawn.rs:29`), so the constant is only wrong in its doc and
   its own test. `docs/factotum-mesh-bringup.md:2276` has the same stale
   value. It is a userland fix to make separately.
