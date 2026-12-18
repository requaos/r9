# draw(3) protocol audit: r9 vs Harvey/Plan 9 (2026-12-16, read-only)

Reference: Harvey `sys/src/9/port/devdraw.c` (abbreviated **H**), `sys/include/draw.h`, `sys/src/libdraw`, `sys/man/3/draw`, `6/image`; 9front donor `.build/9front-donor/sys/src/9/port/devdraw.c` (abbreviated **9F**).
r9 sides: kernel `port/src/devdraw.rs` (**K**), encoder `sys/src/lib/r9-draw/src/wire.rs` (**W**), oracle `tools/r9term/crates/r9term-draw/src/devdraw_srv.rs` (**T**).

Wire basics that match everywhere: all integers are little-endian (H `BGLONG`, K `read_u32` 1697, W `to_le_bytes`), and points and rects are ordered `min.x min.y max.x max.y`. The `'b'` color word is `0xRRGGBBAA` (H 1480, K 1740, W 254).

## 1. Opcode table

Legend: **M** MATCH, **D** DEVIATION, **X** MISSING, **E** EXTRA, `-` means not applicable.

| op | Canonical layout (H line) | len | K kernel | W encoder | T oracle |
|---|---|---|---|---|---|
| `A` | id[4] imageid[4] fillid[4] public[1] (1542) | 14 | X (falls to `Unsupported` 1348/1842) | X | X |
| `b` | id[4] screenid[4] refresh[1] chan[4]@10 repl[1]@14 R@15 clipR@31 color@47 (1467) | 51 | D: guesses between canonical and padded layouts (1718-1752). Canonical is chosen only when the chan at byte 10 is one of the 5 known values, so XRGB32/GREY8 etc. get mis-parsed as padded. screenid and refresh are ignored, so no windows. There is also an extra 49-byte form (1728, 1761). id 0 gives "unknown id", where H gives Eimageexists | D: padded layout (chan@14, clip.max.y dropped) (232-257); fix in progress | D: padded only (332-336). id 0 auto-assigns (351, E) |
| `c` | dstid[4] repl[1] clipR[16] (1561) | 22 | M layout (1123). D semantics: clears repl (H only sets it, 1573), intersects clipr with r when !repl (1137, H does not), allows named images (H errors, 1570) | M (260) | M layout, D clears repl (482) |
| `d` | dst src mask R sp[8] mp[8] (1578) | **45** | D: **37 bytes, one point** (1774), so a canonical 45-byte `d` desyncs the stream. Mask id 0 = "no mask" (1541), but in H id 0 = the screen image, and libdraw substitutes `display->opaque` (draw.c 31) | D: 37 (271) | D: 37 (396) |
| `D` | val[1] debug toggle (1596) | **2** | D: repurposed as the 45-byte draw (1525, 1775). A libdraw `drawsetdebug` desyncs | D: 45-byte draw (282) | D: 45-byte draw, **mp ignored**: the mask is sampled at sp (408, 432) |
| `e`/`E` | dst src c[8] a b thick sp[8] alpha phi (1605) | 45 | X | M (376-401), unused | X |
| `f` | id[4] (1640) | 5 | M (1143). `f 0` is a no-op (H drops the client's screen ref) | M (308) | M (262) |
| `F` | id[4] (1652) | 5 | X | X | X |
| `i` | fontid[4] nchars[4] ascent[1] (1662) | 10 | X | X | X |
| `l` | fontid src index[2] R sp left[1] width[1] (1688) | 37 | X | M (405), unused | X |
| `L` | dst p0 p1 end0 end1 radius src sp (1715) | 45 | X | X | X |
| `m` | commented out in H (1742) and 9F | - | - | - | - |
| `n` | dstid[4] j[1] name[j] (1754) | 6+j | M layout (1164, 1780). D semantics: **copies a pixel snapshot** (1183-1218) and mirrors writes back to the owner (1434), where H shares one Memimage. Existing id gives "unknown id" where H gives Eimageexists | M (428) | X |
| `N` | dstid[4] in[1] j[1] name[j] (1786) | 7+j | M (1226). Minor: re-publishing by the same owner is allowed (H Enamed / Enameused) | M (441) | X |
| `o` | id[4] r.min[8] screenr.min[8] (1816) | 21 | M layout. D semantics: H acts on windows (layers) only and is a no-op otherwise. K rewrites the `rect` of any image and stores but never uses the screen point (1272-1295) | M (316) | D, same as K (487) |
| `O` | op[1] (1839) | 2 | M layout. D: rejects op>11 (1298). Only Clear, S and SoverD are implemented; every other op is silently treated as SoverD (1663-1667). The GPU host-blit path ignores op and **does not reset it** (1591 returns before the 1674 reset) | M layout. ~~D: enum values wrong (38-50)~~ **FIXED (userspace) 2c5add56**: all 12 values match draw.h (DatopS, DoverS, SatopD added) | D: 0, 10 and the rest blend (451) |
| `p`/`P` | dst n[2] end0/wind end1 radius src sp p0 dp[varint] (1848, coords via `drawcoord` 1356) | 31+var | X | X | X |
| `r` | id[4] R[16] (1925); reply comes from a `data` read | 21 | X (data is write-only, 892/958) | X | X |
| `s` | dst src font P clipr sp ni[2] idx[2n] (1949) | 47+2n | X | M (456), unused | X |
| `x` | `s` + bgid[4] bgpt[8] (1950) | 59+2n | X | X | X |
| `S` | id[4] chan[4] (2016) | 9 | X | X | X |
| `t` | top[1] nw[2] ids[4n] (2034) | 4+4n | X | X | X |
| `v` | - (2075) | 1 | M (1305), plus E: feeds `refresh` and handles composite presentation | M (332) | M (272), no-op |
| `y` | id[4] R[16] data (2082) | 21+bpl·dy | D: only 4/3/1-byte formats. Pixel byte order is **R,G,B,A** (`from_be_bytes` 1415, `wire_to_rgba` 1869), where Plan 9 RGBA32 is A,B,G,R and XRGB32 is B,G,R,X. A rect outside the image gives "bad rectangle" (H Ewriteoutside) | M layout (337) | D: 0x4444 is read as **B,G,R,A** (42, 537), the opposite of K |
| `Y` | same + compressed (2083; `cloadmemimage`) | var | M codec (1925-2022, same NMEM/NMATCH and offset math). Minor: no per-row "phase error" check (H cload.c 38/56). Stores pixels via the `y` byte order | M (358) | X |
| `a` (9F) | deprecated | - | - | - | - |
| `w` (9F) | affine warp (9F 2028) | 1+… | X (9F-only) | X | X |

**Counts (26 Harvey opcodes; `m` excluded, 9F `a`/`w` noted only):**

| | MATCH | DEVIATION | MISSING | EXTRA |
|---|---|---|---|---|
| Kernel | 4 (f N v Y) | 8 (b c d D n o O y) | 14 (A e E F i l L p P r s S t x) | 6 (padded and 49-byte `b`, 37-byte `d`, 45-byte `D` draw, text ctl verbs, `damage`/`mousex` files, partial-packet buffering across writes 1066) |
| r9-draw | 12 (c e E f l n N o s v y Y) | 4 (b d D O) | 10 (A F i L p P r S t x) | 2 (`composite on`, damage records) |
| r9term | 2 (f v) | 7 (b c d D o O y) | 17 | 1 (`b` id 0 auto-assign) |

Other encoders found:
- `tools/r9-waybridge/src/rio_bridge.rs:2233` uses the padded `b` with no color word, so the fill is CLIP_BIG. `:2275` uses the 37-byte `d`.
- `tools/r9term/crates/r9term-desktop/src/{surface.rs:640,demo.rs:129}` use the padded `b`.
- `guitools` and `games` go through r9-draw.
- `r9-gpui` software presenter (`software.rs`) uses r9-draw fill and border only.

Opcodes the r9 ports actually use (grep of acme, sam, rio, guitools, games, chat-rs, r9sl, r9-gpui): only **b c d f n N v y**, plus `composite on` in ctl. Text is rasterised client-side (`font.rs` is metrics only), and `s`/`l`/`e` are encoded but never called. So the 14 missing kernel opcodes block **C/libdraw ports** (libframe, acme, sam, rio getwindow) but no current Rust program.

## 2. Semantic deviations (layouts agree)

| # | Topic | Plan 9 | r9 | Ref |
|---|---|---|---|---|
| S1 | mask id 0 | the screen image; libdraw always sends `display->opaque` | K still reads 0 as "no mask". **FIXED (userspace) 501edcc4**: r9-draw allocates one 1×1 replicated GREY8 white mask per Display (GREY8 because K rejects GREY1) and sends it for every unmasked fill/draw. K samples it at `rect.min` with coverage 255, so CPU output is unchanged. K's GPU host-blit path only runs when `mask.is_none()` (K 1557), so it no longer fires; no current userspace program binds `#i` images to GPU resources | H 1587 `drawimage`, libdraw draw.c 31; K 1541; W image.rs, display.rs |
| S2 | Replication | source/mask tiled modulo rect (`drawreplxy`), clipped by `src->clipr`/`mask->clipr` (`drawclip`, libmemdraw drawclip.c 228) | samples **`rect.min` only**, so only 1×1 tiles are correct. Source clipr is ignored | K 566-569, 1600-1627; T 510-516 |
| S3 | Alpha | colors are **premultiplied** (allocimage(2) 197) | K `blend` multiplies src by alpha again (non-premultiplied), 1895-1916. T forces dst alpha 0xFF (462) and treats the mask as binary (436) | |
| S4 | Ops | 12 Porter-Duff ops, reset to SoverD after each use | 3 ops; S/Clear ignore partial mask coverage; GPU path leaks op | K 1663, 1591 |
| S5 | Image 0 | one shared screen for all clients | each client has a private `fb` "screen" (K 375, 399-430); the screen chan is fixed to shorthand 0x4444 (417) | |
| S6 | `n` sharing | aliases the same image | snapshot plus write-mirroring; owner writes made after the attach are not seen by the child | K 1183-1219 |
| S7 | Framing | each write must hold whole messages (Eshortdraw); many messages per write allowed | K buffers partial packets (E). **FIXED (userspace) 1c20936b**: the T vfs applies every whole message in a write (`DevDrawServer::apply_stream`) and refuses a trailing partial one, as H does. Reading `/dev/draw/new` now returns the 144-byte 12×`%11d ` ctl record | |
| S8 | Errors | bare strings (H 174-191) | "devdraw: " prefix; Eimageexists is reported as "unknown id"; Ewriteoutside is reported as "bad rectangle" | K 281-292 |

## 3. Channel descriptors and pixel byte order

Plan 9 packs `__DC(t,n)=(t<<4)|n` (draw.h 123-146), with R=0 G=1 B=2 K=3 A=4 M=5 X=6:

| chan | value | memory bytes |
|---|---|---|
| RGBA32 | 0x08182848 | A,B,G,R |
| XRGB32 | 0x68081828 | B,G,R,X |
| ARGB32 | 0x48081828 | B,G,R,A |
| RGB24 | 0x00081828 | B,G,R |
| GREY8 | 0x38 | |
| CMAP8 | 0x58 | |
| GREY1 | 0x31 | |

| Site | Problem |
|---|---|
| K 169-182 | The shorthand 0x4444/0x0444/0x0008 is **not Plan 9**. `CHAN_PLAN9_RGB24 = 0x08182838` is wrong: that value is "r8g8b8k8", and the real RGB24 is 0x081828. GREY8 0x38, XRGB32, CMAP8 and k1 are rejected (`BadFormat`) |
| K 2060 | ctl/new chan field is the literal `"4444"`. libdraw `strtochan` fails, so `initdisplay` gets chan 0 and **`namedimage`/`getwindow` fail with "bad channel '4444'"** (alloc.c 160-162) |
| W color.rs 11-19 | The same shorthand. `XRGB32 == RGB24 == 0x0444` (a 3-byte format) while `ctl_name` says "x8r8g8b8" (4-byte); `CMAP8 == GREY8` |
| T 40-52 / W color.rs 34-46 | The "classic" spellings 0x18283848, 0x48182838 and 0x08182838 are not valid Plan 9 chans. The real RGBA32/XRGB32/ARGB32 fall through to `RgbaDirect` (R,G,B,A), which is the wrong order |
| Byte order | Three conventions are live: K stores R,G,B,A; T stores B,G,R,A; Plan 9 stores A,B,G,R. Apps split accordingly: `rio desktop.rs:2810` and `games/tools.rs:127`/`guitools/tools.rs:543` send RGBA (the kernel order), while `guitools/canvas.rs:135`, `games/render.rs:39` and `domctl/render_draw.rs:90` send BGRA (the T order). **On the kernel those swap red and blue** |

## 4. File-level protocol

| File | Plan 9 (H) | r9 | Verdict |
|---|---|---|---|
| `new` read | open converts to ctl; 12×`%11d ` (chan `%11s` via `chantostr`), 144 B (1197) | 144 B, right-justified plus a space (K 2042-2075) | M layout, **D chan string** |
| `ctl` read | one-shot `infoid` (reset to -1, 1204); a short read gives Eshortread | persistent `last_named_id` (2052); short reads allowed | D minor |
| `ctl` write | exactly 4 bytes = LE image id to report (1301-1305) | text verbs `bind-gpu`/`unbind-gpu`/`label`/`composite on`/`top`/`resize` (1020-1061); a 4-byte write is an error | D + E |
| `ctl` open | exclusive (`busy`, Einuse, 1072) | shared. ~~r9-draw re-opens `<n>/ctl` after `n`~~ **FIXED (userspace) 5ce7d802**: r9-draw re-reads the record through the `new` fd it opened at init (seek 0 + read), like libdraw's `pread` of ctlfd (alloc.c 140). Open item: r9's text verbs (`composite on`, `label`) still need a `<n>/ctl` fd, opened once on first use and kept, because K treats writes on the `new` fd as draw data. Sending them through the init fd needs a K change | D (client, verbs only) |
| `data` read | returns the `r` result exactly once, else "no draw data" (1223) | not readable (958) | X |
| `refresh` | blocking; 20-byte binary records `id rect` (1234-1264) | non-blocking; **16-byte** `rect` records fed from `v` dirty rects (913-938) | D |
| `colormap` | text, 256 × `"%11d %11lud %11lud %11lud\n"`; writes are text lines (1207, 1307) | raw 768-byte binary read/write (956, 982-991) | D |
| `winname` | `#i/winname` = screen name (1172); rio per-window `window.%d.%d` (rio wind.c 96) | kernel has none; rio serves `win.<id>` (desktop.rs 2677) | M convention, D name (harmless) |
| rio `wctl` read | `"%11d %11d %11d %11d %s %s "`, blocks until change (xfid.c 787, wind.c 412) | `{:11}` pads the strings, appends `\n`, non-blocking (windev.rs 401) | D minor |
| rio `window` | image(6) dump of the window (xfid.c 751-785) | text rect (windev.rs 396) | D |
| rio `winid`/`label` | `"%11d "` / raw label | `"{}\n"` / label + `\n` (windev.rs 395, 412) | D minor |
| image(6) uncompressed | 5×12-byte header + bytesperline rows | guitools encode M. **FIXED (userspace) a10c8a3b**: decode follows the `strtochan` packing (r8g8b8a8 = A,B,G,R; x8r8g8b8/a8r8g8b8 = B,G,R,X/A; k1-k8 and sub-byte depths) and rejects "bgr8" and m8 | M |
| image(6) compressed | `compressed\n` + header + blocks (`%11d maxy %11d nbytes` + data) | **FIXED (userspace) 5478eef1** with `r9_draw::imagefile`, which guitools uses since a10c8a3b. It is `creadimage`/`cloadmemimage`: 1024-byte window per block, nb ≤ max(6000, 2·bpl), maxy checks, phase errors and before-block matches refused. Sizes are checked before allocation: an i32 cap, the caller's cap, and ≤17× the remaining input | M |
| subfont | image + 3×12 `n height ascent` + (n+1)×6 Fontchar | M metrics. **FIXED (userspace) 4e6fc0b7**: compressed subfonts decode, capped at 16 MiB of pixels. A test decodes Harvey `fixed/7x13.0000` and is skipped when that file is absent. Still: min.x<0 rejected, masks k1-k8 only, old ldepth headers rejected | M (minor D) |
| font file | `height ascent` + `min max [offset] file` | M (fontfile.rs 169-218) | M |
| Refresh modes | Refbackup/Refnone/Refmesg for windows only (draw.h 69, H 1489) | refresh byte ignored (no screens) | X |

## 5. Ranked issues and fix ownership

| Rank | Issue | Fix touches |
|---|---|---|
| 1 | `d` is 37 bytes and `D` repurposed (K 1774-1775, 1525; W 271, 282; T 396; waybridge 2275) | port/src (**owner approval**) + r9-draw + r9term + waybridge in one coordinated commit |
| 2 | ctl chan `"4444"` and the non-Plan 9 chan shorthand (K 2060, 169-182; W color.rs 11-19; T 40-52) | port/src (approval) for chantostr and canonical chans; userspace for constants |
| 3 | Pixel byte order: K RGBA vs T BGRA vs Plan 9 ABGR; apps split (§3) | port/src (approval) + T + apps |
| 4 | `b` padded layout and guessing (known; userspace fix in progress) | userspace now; K guess removal later (approval) |
| 5 | mask 0 = opaque (S1) | **FIXED (userspace) 501edcc4**. K mask-0 semantics and the host-blit `mask.is_none()` gate are left for the kernel step |
| 6 | Replication = rect.min only, premultiplied alpha, op subset, GPU op leak (S2-S4) | port/src (approval); T |
| 7 | PorterDuff enum values (W 38-50) | **FIXED (userspace) 2c5add56** |
| 8 | refresh 20 B, colormap text, ctl 4-byte write, exclusive ctl, `r` + data read | port/src (approval). r9-draw no longer re-opens ctl for reads (**FIXED (userspace) 5ce7d802**). Its text verbs still need `<n>/ctl` |
| 9 | Missing A/S/F/t/o-windows, s/x/i/l, L/p/P/e/E | port/src (approval); only needed for C libdraw ports |
| 10 | T vfs one-packet-per-write, no ctl read (S7) | **FIXED (userspace) 1c20936b** |
| 11 | Compressed image(6)/subfont, r8g8b8a8 decode order | **FIXED (userspace) 5478eef1, 4e6fc0b7, a10c8a3b** |

**Suggested sequencing:**
1. Userspace now, no approval needed: `b` canonical (in progress), PorterDuff enum, opaque-mask image (#5), T framing (#10), image/subfont decoders (#11). Also make r9-draw read the ctl record from the fd it already holds.
2. One approved kernel and userspace step: canonical chans plus `chantostr` in ctl, canonical byte order, and switching all four encoders and K together to the 45-byte `d` with the 2-byte `D`. `d` cannot be told apart by length inside a stream, so the switch must land atomically or behind a ctl opt-in.
3. Kernel semantics: repl modulo tiling, src/mask clipr, premultiplied SoverD, the full op set, the GPU op reset.
4. File formats: refresh, colormap, 4-byte ctl write (keep the text verbs as the non-4-byte case), `r` and data readback.
5. Only if C libdraw ports are planned: the screen/window opcodes and the font cache, line, poly and ellipse opcodes.
