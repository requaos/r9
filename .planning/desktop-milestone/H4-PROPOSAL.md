# H4 owner-review proposal — devdraw `b` canonical-only parse

Status: PROPOSED, needs owner approval (port/src). Diff: `H4-kernel.diff` (port/src/devdraw.rs only, kernel tests included; `git apply` on feat/declarative-desktop c8340eb2). No userspace change was needed.

## What is removed
- `parse_alloc` layout guessing: a 51-byte `b` was read canonically only when the u32 at bytes 10..14 passed `format_from_chan`; otherwise it was read as the retired r9 padded layout (chan@14, R@19, clipR@35, 12 bytes of clip used). Any canonical `b` with a chan the kernel refuses was silently misread instead of reported.
- The 49-byte "classic" `b` (chan@8, R@13, clipR@29, color@45) in both `parse_alloc` and `packet_len`.
- `looks_like_alloc51`, the 49-byte stream heuristic in `packet_len`. A 49-byte prefix of a `b` is now always held for the last two bytes, like every other short message.
- The module doc's "classic 49-byte `b` is also accepted".

## What it does now (Harvey devdraw.c, read-only reference)
| Field | Harvey | r9 after H4 |
|---|---|---|
| length | `m = 1+4+4+1+4+1+4*4+4*4+4` = 51 (1470), Eshortdraw if short (1471) | `packet_len` = 51; `parse_alloc` `require_len(51)` |
| id | `BGLONG(a+1)` (1473) | `read_u32(1)` |
| screenid | `BGSHORT(a+5)` (1474): only the low 16 bits | `u16` from bytes 5..7 |
| refresh | `a[9]` (1475), checked only when screenid≠0 (1489-1500) | not read (no screens) |
| chan | `BGLONG(a+10)` (1476) | `read_u32(10)` |
| repl | `a[14]` (1477) | `packet[14] != 0` |
| R / clipR | `drawrectangle(a+15)`, `(a+31)` (1478-1479) | `read_rect(15)`, `read_rect(31)` |
| color | `BGLONG(a+47)` (1480) | `read_u32(47)` |
| id in use | `drawlookup` → Eimageexists "image id in use" (1481); id 0 is the client's screen image (installed 1079), so `b 0` is also in use | new `DrawError::ImageExists` "devdraw: image id in use" for id 0 and duplicates (was "unknown id for draw image") |
| screenid≠0 | `drawlookupscreen` → Enodrawscreen "unknown id for draw screen" (1484, 533) before any refresh check | new `DrawError::NoScreen` "devdraw: unknown id for draw screen"; checked after id-in-use, as in Harvey |

Refresh values (Refbackup 0 / Refnone 1 / Refmesg 2, draw.h 69-71; "unknown refresh method" otherwise) only matter on the screen path. r9 has no `A`/`S` screens yet, so every non-zero screenid is unknown and Harvey would fail at the screen lookup before reading refresh. With screenid 0 Harvey ignores the refresh byte, and so does r9. Real screen-backed allocation and refresh validation land with H8.

## Wire-compat analysis
Senders this breaks: anything still emitting the padded layout, the 49-byte form, a non-zero screenid, or reusing id 0.

Survey (all `b` encoders tree-wide, at c8340eb2):
- `sys/src/lib/r9-draw/src/wire.rs` `encode_alloc` (228-250): canonical; callers in `display.rs` (165, 180, 292) all pass screen_id 0. Golden test `alloc_matches_the_plan9_layout` compares against a Harvey-layout builder.
- `tools/r9term/crates/r9term-draw/src/devdraw_srv.rs`: oracle parses canonical only (437-444); test packets (614, 767) canonical.
- `tools/r9term/crates/r9term-desktop/src/{surface.rs:640,demo.rs:129}`, `r9term-vfs/src/server.rs:650`: canonical (chan@10, R@15, clipR@31).
- `tools/r9-waybridge/src/rio_bridge.rs:2237` `encode_alloc_image`: canonical, screenid 0, refresh 0.
- `sys/src/libstd_r9/examples/cpusrv/tests/role_inversion.rs:394`: canonical.
- `port/tests/devdraw_test.rs:45`, `port/tests/audit_t2c_devdraw.rs:31`: canonical.
- guitools, games, domctl, rio, fbcons, acme: no hand-built `b`; they go through r9-draw. Their test decoders (rio compositor.rs 386, wsys_style.rs 48, games render.rs 51, domctl qr_draw_e2e.rs 43, r9-draw display_wire.rs 35) all read 51 bytes at canonical offsets.
- No C draw encoders under `sys/`; no `b` packets in nix gate, shell or Python fixtures.
- The only padded sender left was in the kernel itself: the `resize_tests` "client-library alloc layout" packet, converted to canonical in this diff. `boot_check` was already canonical.

So no live sender breaks. The error-string change (`b` id 0 / duplicate) is only observed by callers that already failed.

## Tests (in-file, `chan_tests`)
- `b_golden_bytes_use_the_harvey_offsets`: literal 51-byte hex vectors from the Harvey layout for XRGB32 (clipR clipped to R), GREY8 replicated (clipR kept) and CMAP8; checks chan/rect/clipr/repl/colour, and that the test `alloc` helper equals the XRGB32 vector.
- `b_with_a_screen_id_is_an_unknown_screen`: screenid 1 (refresh 1) → "devdraw: unknown id for draw screen", no image; screenid 0x10000 with refresh 7 is accepted (BGSHORT; refresh ignored without a screen).
- `b_id_zero_or_in_use_is_eimageexists`.
- `b_is_51_bytes_with_no_49_byte_or_padded_form`: a 49-byte prefix stays pending and completes to XRGB32; a padded-layout packet is refused.

## Verification done (diff applied, then port/src reverted)
2026-12-16, on c8340eb2 with the diff applied (darwin host, no QEMU):
- `cargo xtask test`: exit 0, 165 suites ok, no failures; includes port lib (the 4 new `b_*` tests), `port/tests/devdraw_test.rs`, `port/tests/audit_t2c_devdraw.rs` and r9term-draw (16 tests).
- `cargo xtask clippy`, `--arch aarch64 --config virtshell`, `--arch x86-64 --config q35cpu` (the CI legs): all exit 0, no warnings in devdraw.rs (pre-existing warnings elsewhere only).
- `sys/src/lib/r9-draw` `cargo test`: 114 passed.
- `git apply --check H4-kernel.diff` on a clean tree: ok. Diff stat: port/src/devdraw.rs +128 −51.

## Gates to run after approval
- arm64 kernel byte change: quick pass (tier-1 HVF + TCG; smoke, net-smoke, cpu on HVF) and the desktop evidence venue (rio, fbcons, acme draw normally; boot_check `b`+`d` passes).
- x86_64 kernel byte change: green CI on the commit (CORR-02).

## Open questions for the owner
1. screenid width: follow Harvey's `BGSHORT` (low 16 bits; screenid 0x10000 means "no screen") as proposed, or read all 32 bits and refuse any non-zero value? libdraw only sends small ids, so this only matters for malformed input.
2. Error strings keep r9's "devdraw: " prefix (audit S8) with Harvey's text; dropping the prefix is a separate, device-wide change.
3. Out of scope, noticed: r9 refuses inverted R/clipR (`read_rect` BadRect) where Harvey's `drawrectangle` does not, and a CMAP8 `b` with colour 0x000000FF reads back 0x555555FF (colormap/normalize, H6/H7 territory).
