# H7 — draw file formats (proposal, port/src needs owner approval)

Base: `feat/declarative-desktop` at c8340eb2 (H3+H5+H9 integrated, e0b17381).
Kernel diff: `.planning/desktop-milestone/H7-kernel.diff` (`git apply` on that base; not committed).
Userspace: r9-draw commit on this branch (see "Userspace"), which works on both the current and the proposed kernel.
Reference: Harvey `sys/src/9/port/devdraw.c`, `sys/src/libdraw/{init,alloc,unloadimage,readcolmap,writecolmap}.c`, draw(3).

## Per-item Harvey mapping

| Item | Harvey | Before (r9) | After (diff) |
|---|---|---|---|
| `new` open | devdraw.c 1056-1061: `drawnewclient`, then `c->qid` becomes `Qctl` of that client; the Qctl case marks it busy (1070-1074) | new chan kept `NODE_NEW`; writes on it were draw data | the new chan's qid is `NODE_CTL`; one ctl ref is held (`ctl_refs = 1`); a second `<id>/ctl` open fails `devdraw: ctl in use` (Einuse). `ref_open` counts dups, close releases (r9's dup model, not Harvey's single `busy` bit) |
| ctl read | 1182-1205: `n < 144` is Eshortread; `infoid < 0` is Enodrawimage; `infoid` 0 = screen, else `drawlookup`; one snprint of 12 × `%11d`/`%11s` fields plus a space; then `infoid = -1`. Offset ignored | persistent `last_named_id`, offset reads, short reads allowed | `DrawClient::read_ctl`: same rules. `infoid` starts at 0 (Harvey `memset`), is set by `'n'` (1783) and by 4-byte ctl writes, and is spent by each read. Any image id is reportable, not only named ones |
| ctl write | 1301-1305: exactly 4 bytes, `infoid = BGLONG(a)` (no validation); anything else "unknown draw control request" | text verbs only; a 4-byte write was an error | a 4-byte write sets `infoid` (LE, unchecked; the read reports Enodrawimage). Every other length is r9's text verbs (`bind-gpu`, `unbind-gpu`, `label`, `composite on`, `top`, `resize`), unchanged. Decision: the verbs stay ctl writes (r9 extension) and now go through the init fd, so r9-draw needs no `<id>/ctl` open. A 4-byte verb (`top\n`) would be read as an image id; r9-draw refuses to send one |
| data write | 1343: `drawmesg` | `<id>/data` and `new` | `<id>/data` only (Plan 9). The init fd is ctl |
| `r` message | 1919-1944: `r id[4] R[16]`; `rectinrect(r, i->r)` else Ereadoutside; `bytesperline(r) × Dy(r)` bytes via `memunload`; replaces `readdata` | unsupported opcode | `b'r'` (21 bytes) in `packet_len` and `apply_packet`; `DrawClient::unload` packs each stored pixel back with `PixelFormat::encode` + `write_wire` (inverse of `read_wire`): Plan 9 memory order, sub-byte depths leftmost pixel high. A refused `r` leaves no readdata |
| data read | 1223-1232: no readdata is "no draw data"; `n < nreaddata` is Eshortread (data kept); else all of it, freed | not readable | `DrawClient::read_data`: same. `data` now opens OREAD/OWRITE/ORDWR (libdraw opens ORDWR) |
| refresh records | 344-368 `drawrefresh`: one `Refresh` per DImage, `combinerect`; 1234-1264 read: `n < 20` Ebadarg; sleep on `refrend` until `refreshme || refresh`; whole 20-byte records `id minx miny maxx maxy` (BPLONG, LE) | 16-byte rects, non-blocking, fed by every `v` flush's dirty rects (unbounded if unread) and by resize | `refresh: Vec<(u32, Rect)>`, one record per image id, combined. Records are 20 bytes LE. The `v` feed is dropped (Plan 9 queues refresh only for Refmesg windows; a libdraw client that redraws on refresh would loop on its own flushes). The only r9 source is a screen resize, queued as `{0, screen rect}` (r9's stand-in for `refreshme`; there are no windows until H8) |
| refresh blocking | `sleep(&cl->refrend, drawrefactive)`, woken by `drawwakeall` after each data write | never blocked | the live `devdraw::read` loops `prepare_block` → `poll_refresh` → `devcons::block_current`, like the mouse readers. Waiters are counted per client; `REFRESH_WAKE` counts clients that have a waiter and records, and `mouse_pending()` (the arm64 tick's display-event test) also returns true while it is non-zero, so the tick's `cons_input_wake` readies the reader. Level-triggered: no lost wake, and unread records with no reader cost no ticks. `DrawDevice::read` (the device core, used by tests and `boot_check`) never sleeps: an empty queue is an error there |
| colormap read | 1207-1221: 256 × `"%11d %11lud %11lud %11lud\n"` (48 bytes, 12288 total), `readstr(offset)` | raw 768 bytes | `colormap_text()`, offset reads as before |
| colormap write | 1307-1341: per line (≤127 bytes, newline-terminated) `tokenize` to 4 fields, `strtoul(...,0)`, index 0..255 and values ≤255 else Ebadarg; returns bytes consumed (an unterminated tail is not consumed) | exactly 768 raw bytes | `write_colormap`: same, with `strtoul0` (base 0: `0x` hex, leading-0 octal, decimal). Negatives are refused (Harvey's int casts let `-1` through for r/g/b). `colormap` now also opens OWRITE (libdraw `writecolmap` opens OWRITE) |
| boot_check | — | read the `refresh` rect the `v` flush queued | the `v` no longer queues refresh, so boot_check now writes `r` of the drawn 64×64 and reads it back through `data`, comparing two corners with the framebuffer. The printed line `devdraw: #i client … flush ok` is unchanged |

Not changed (deviations kept, noted for later): the colormap stays per client and starts as a grey ramp, while Harvey's file is the hardware map and memdraw's CMAP8 uses `memdefcmap` (rgbv), so r9's CMAP8 decode still follows the per-client file (an H5 follow-up). `ctl` reads ignore the offset, as Harvey does. Refresh readers are woken only on arm64: the x86_64 q35 tick does not call `mouse_pending()`, so x86_64 mouse readers have the same gap today. A note during a blocked refresh read behaves like one during a mouse read.

## Wire/file compatibility

The one break is the `new` fd: on the proposed kernel it is ctl, so a client that writes draw data on it fails (`unknown ctl verb`, or a 4-byte write taken as an image id). r9's text verbs on `<id>/ctl` also fail, because `new` already holds ctl (Einuse). Plan 9 libdraw's own sequence (open `new`, read 144, open `<id>/data` ORDWR and `<id>/refresh` OREAD, pread ctlfd after `n`, `unloadimage`, `readcolmap`/`writecolmap`) now works unmodified.

| Reader/writer | Touches | Change needed |
|---|---|---|
| r9-draw `FsDrawTransport::connect` / `DevDrawFiles` | writes data on `new`, verbs on `<id>/ctl` | **yes, done on this branch.** `connect` opens `new` ORDWR, reads 144, then sends data to `<id>/data` (ORDWR) when it exists, else stays on `new` (r9term-vfs has no `<id>/data`). With `<id>/data` in use it probes the init fd with a 4-byte image id 0: the proposed kernel accepts it (infoid = screen, harmless); the current kernel takes it as opcode 0 and refuses it (pending cleared, nothing applied). Accepted means verbs go through the init fd; refused means the old lazy `<id>/ctl` open. `read_ctl` keeps re-reading the init fd after `n` (works on both: `'n'` sets infoid) |
| rio, acme, fbcons, guitools, games, domctl, inst | all connect through r9-draw (`Display::connect`, `connect_root`) | none beyond rebuilding with the new r9-draw. None reads `refresh` or `colormap` or sends `r` |
| rio composite probe (`enable_composite`) | `damage` open then `composite on` | none: `DrawFiles::write_ctl` routes the verb |
| r9-gpui `label`/`bind-gpu` | rio's `/dev/wsys/<id>/wctl`, not devdraw | none |
| r9term-draw oracle (`DevDrawServer`) | wire interpreter; `ctl_record` already prints Harvey's 144-byte layout with infoid 0 | none. It has no `r`; r9-draw does not send `r` yet |
| r9term-vfs (`/dev/draw/new` only, data on new) | host 9P tree | none: r9-draw falls back to data on `new` when `<id>/data` is absent. Making it Plan 9-shaped (`<id>/data`) is optional |
| kernel tests / boot_check | new-fd writes, 64-byte ctl reads, 16-byte refresh | updated in the diff |

**Not a hard break if userspace lands first.** The r9-draw commit works on the current kernel (host test plus the probe analysis above), so the order is: land r9-draw, rebuild the image, then apply the kernel diff. Binaries built against the old r9-draw do break on the new kernel, so kernel and image must not mix generations; since the image is built from the tree, one landing of both (userspace commit first) is simplest.

## Userspace

- `sys/src/lib/r9-draw/src/display.rs`: `FsDrawTransport::connect_dir` (the `connect` body, with the draw directory as a parameter for host tests), the `<id>/data` open, the 4-byte probe, `verbs_on_ctl()`.
- `sys/src/lib/r9-draw/src/damage.rs`: `DevDrawFiles` routes verbs through the held init fd when `verbs_on_ctl`, else opens `<id>/ctl` once; refuses a 4-byte verb on the init fd.
- `sys/src/lib/r9-draw/tests/connect.rs`: the open sequence over a stand-in directory (data to `5/data`, probe plus `composite on` on `new`, no `5/ctl`), and the no-`<id>/data` fallback.

## Tests in the kernel diff (golden from Harvey layout)

`port/tests/devdraw_files_test.rs` (new): the 144-byte info block as Harvey's `%11d `/`%11s ` fields, Eshortread under 144, one-shot infoid, Einuse on `<id>/ctl`; 4-byte writes selecting an image (k1 rect) and the screen, unknown id failing on read; `n` setting infoid for libdraw's pread; verbs through the init fd; `r` + data read for r8g8b8a8 bytes and k1 sub-byte packing, short read keeping data, one-shot data, refused `r`; 20-byte refresh records with id 0 and combinerect, Ebadarg under 20; colormap golden lines, offset read, text write with hex/octal, unconsumed tail, Ebadarg cases, OWRITE open.
`port/src/devdraw.rs` `refresh_wake_tests`: waiter accounting (wake only with a waiting reader and records).
Updated: `resize_tests` (new fd is ctl and refuses data; 20-byte resize record), `composite_tests` fixture (verbs on the init chan, a counted dup), `chan_tests::client` (returns the data chan), `devdraw_test.rs` and `audit_t2c_devdraw.rs` (144-byte ctl reads; a flush queues no refresh).

## Verification (diff applied in the worktree, then port/src reverted)

Run 2026-12-16 with the kernel diff and the r9-draw commit both applied:
- `cargo xtask test`: exit 0, 3296 tests passed, 0 failed (includes the new `devdraw_files_test` 7, devdraw lib tests 39).
- `cargo xtask clippy` (default), `--arch aarch64 --config virtshell`, `--arch x86-64 --config q35cpu`: all exit 0, no diagnostics in devdraw (the other warnings are already on the base).
- r9-draw `cargo test`: 116 passed (new `tests/connect.rs` 2); `cargo clippy --all-targets` clean.
- r9term-draw `cargo test -p r9term-draw`: 19 passed. rio host tests against the new r9-draw: 302 passed.
- `rustfmt --check`: no new findings in devdraw.rs (6 on the base, unchanged).
- No QEMU run (the slot is owned elsewhere).

Gates still needed after approval: arm64 quick pass (`boot-r9-smoke`, `boot-r9-tier1` HVF + TCG, `boot-r9-net-smoke`, `boot-r9-cpu`) — boot_check's readback replaces the refresh check; and the desktop evidence venue (rio, acme, fbcons connect through `<id>/data` with verbs on the init fd; rio composite probe must report Enabled; pixels unchanged vs the last iteration). x86_64 kernel bytes change too (port/src), so the x86_64 rule in STATE.md applies.

## Overlap with H4 and H6 (all port/src/devdraw.rs, base c8340eb2 line numbers)

| H7 hunk (base lines) | What | Overlap risk |
|---|---|---|
| 1-8 | module doc, first paragraph | H4 may edit the layout paragraph at 14-17: separate hunks |
| 37, 69-78 | `AtomicUsize` import, `CTL_RECORD`/`REFRESH_RECORD`/`COLORMAP_LINE`/`REFRESH_WAKE` | none expected |
| 588-604, 633-643 | `DrawClient` fields and `new` | H6 may add fields (op state); textual conflict only |
| 897-904 | `resize_screen` queues `{0, rect}` | none |
| 1078-1110 | `open`: new→ctl, ctl busy, modes | none |
| 1120-1180 | `read`: ctl/data/refresh/colormap | none |
| 1180-1205, 1213-1218 | `write`, `close` | none |
| 1362-1367 | `'f'` drops the `last_named_id` reset | low |
| 1428 | `'n'` sets `infoid` | low |
| 1530-1536 | `'v'` drops `client.refresh.extend(dirty)` | **H6** if it reworks `v`/presentation; the 'O' arm (1507-1515, H6's op set) is untouched |
| 1556-1559 | `'r'` arm after `'Y'` | low |
| 1982-1988 | `packet_len`: `b'r' => 21` after `b'O'` | **H4** rewrites the `b'b'` arm at 1964-1979; separate hunk, 3 lines apart |
| 2209-2240 | `draw_ctl` replaced by the per-client file block (`impl DrawClient`, `Drop`, `PixelFormat::write_wire`, `strtoul0`) | none |
| 2453-2465, 2611, 2631-2640, 2682-2687 | `mouse_pending`, live `open`/`read`/`read_refresh`, `ref_open` | none |
| 2732-2790 | `boot_check` (ORDWR data, `r` readback) | H4 may change boot_check's `b` packet (2748-2755): adjacent, separate hunk |
| 3022-3036 | `resize_tests` new-fd test | **H4** edits the padded `b` alloc in this test at 3039-3045; my hunks end at 3035 |
| 3068-3090 | resize refresh record, `refresh_wake_tests` module | none |
| 3184-3188 | composite fixture: ctl = counted dup of the init chan | low |
| 3294-3297 | `v` queues no refresh | **H6** if it edits composite flush tests |
| 3314-3320 | `host_blit_adds_damage_only`: `child_ctl` = `child_new.dup()` | **H6** (host-blit opaque mask) likely edits this test: one-line conflict |
| 3519-3530, 3591-3597 | `chan_tests::client` returns the data chan; ctl test opens new itself | H6 tests that call `client()` keep working (they write data) |

Recommended apply order: **H4, H6, H7**. H4 and H6 change parsing and draw semantics in regions H7 leaves alone; H7's hunks near them are small (`packet_len` one line, the `v` one-line removal, two test lines), so rebasing H7 last means re-cutting at most those three hunks. H7 also rewrites the tests H4/H6 might extend to write on the new chan; tests added by H4/H6 that write draw data on the `new` chan must open `<id>/data` after H7.
