# Declarative desktop milestone — tracker

Branch: `feat/declarative-desktop` (from `9fe5bde4`). Design: `docs/r9-declarative-desktop-plan.md`.
Contract: `sys/src/lib/r9-desktop-config/CONTRACT.md` (frozen v1 types `9e25f7f3`).
Orchestrator owns: Cargo manifests/lockfiles, `rio/src/{desktop,main,lib}.rs` until E1 assigned, this file.
Baseline: `BASELINE.md` (603c25e1). Pre-existing failures: guitools `tests/wire.rs::a_vt_frame_reaches_the_draw_transport`; inst 2 argv tests fail only with long macOS $TMPDIR (pass with TMPDIR=/tmp). rio has 11 pre-existing clippy warnings.

## Owner holds
| Hold | Status | Doc |
|---|---|---|
| B1 kernel input (`#i/mousex`, wheel) | interface APPROVED 2026-12-15 with recs (tick pump yes, legacy msec counter, EV_BITS probe yes); DIFF APPROVED + integrated 4040e885; follow-ups: wheel carry DIFF APPROVED + integrated, x86_64 byte check (in progress) | B1-PROPOSAL.md, B1-kernel.diff |
| B2 kernel named-image presentation | interface APPROVED 2026-12-15 with recs (cut links on unpublish for all, poll, GPU-bound Z-order out of scope); DIFF APPROVED + integrated c5f27257 | B2-PROPOSAL.md, B2-kernel.diff |

## Work packages
| WP | Status | Ref |
|---|---|---|
| contract freeze / A1 contract | merged | 9e25f7f3, e3e0c926 |
| A8 doc correction | merged | fbe8a8c5 |
| DesktopRole.settings scaffolding + deps | merged | 27e623b0 |
| A2+A3 r9-nixcfg schema/emit/wizard | merged (+ review fix: unknown keys under mkIf, closed services.desktop) | 2a938395, 8fd48109 |
| A4+A5 host Nix + parity | merged | 94c22465 |
| A6 generation desktop.cfg | merged | e610b42a |
| A7 session-safe activation | merged | d7ee81fc |
| B0 mousex userspace transport | merged | 6b4fb973 |
| B1 kernel input | merged (owner-approved) + wheel carry | 186160b9, 508ef5a4 |
| B2 kernel presentation | merged (owner-approved) | b9c7e4de |
| C1 theme/geometry | merged (classic now from contract preset) | e274c70b |
| C2 wallpaper | merged | 8665d06b |
| C3 effects | merged | d4b90234 |
| C4 GPUI adapter | merged (+ shadow knockout fix) | f284aaa1, b7cb1a03 |
| C5 config loader | merged | 718311ab |
| D1 font loader | merged | cfce7ed5 |
| D2 shell font + ConsoleLayout | merged | ae0aad50 |
| D3 pointer remapper | merged | c42350a8 |
| D4 mouse FIFO | merged | 3897a9ed |
| D5 scroll policy + GPUI | merged (+ GPUI page/acme wiring fix) | 847a3add, 4c7feac0 |
| D6 shell selection/editing | merged | b200d6b4 |
| E1 desktop integration ph1+ph2 | merged | 80f116a0, 704153cc |
| E2 window/wsys ph1+ph2 | merged | 65e72506, 3fff9e22 |
| C6 r9-draw composite/damage | merged | a67bacc5 |
| A8 docs | merged | e4853447 |
| E3 live harness + mousetrace | merged | 20a41aae, d20f89ea |
| E4 reviews (config stack; rio/input) | done; all findings fixed | |

## Discovery facts to honour
- test-user runs r9-rebuild `--lib` only → put key regression tests in src/ cfg(test) as well.
- `switch` promotes without --apply (kept); --apply uses fresh supervisor state → must exclude rio / session_pending.
- Rust evaluator accepts unknown keys → add recursive check for new groups. No registry key/count equality check exists → A5 adds.
- Pre-existing input bugs (R5): wheel double delivery (desktop.rs:622/902), native Window.mouse unbounded growth (window.rs:405), GPUI sticky modifiers from runes (keymap.rs:101, event.rs:319), no capture, wsys short-read duplication (window.rs:215).

## Gate evidence
See BASELINE.md for pre-milestone. Milestone results at 2026-12-15 (branch HEAD after E1 phase 2):
| Gate | Result |
|---|---|
| nix flake check --no-build | PASS |
| cargo xtask check / clippy | PASS / PASS |
| cargo xtask test (c94cdd47, B1+B2+wheel) | PASS 3245/0 |
| cargo xtask test-user | PASS (r9-rebuild 17 lib tests, was 3) |
| audit_licenses.py / retire-check --strict | PASS / PASS |
| crate tests: desktop-config 42, nixcfg 139, parity 6, rebuild 70, r9-draw 95, rio 294, r9-gpui 30, inst 31, acme 38, mousetrace 8, r9term 95 | PASS (0 failures) |
| guitools 80/1 | PRE-EXISTING FAILURE (wire.rs::a_vt_frame_reaches_the_draw_transport, baseline) |
| clippy all affected crates | PASS (rio: only pre-existing `cfg r9` warning) |
| aarch64 std cross-builds rio, r9-rebuild, mousetrace, acme | PASS |
| boot-r9-smoke (B1 only; integrated d4e0c66a) | PASS / PASS |
| arm64 quick pass on d4e0c66a (K3+K4): tier-1 HVF, tier-1 TCG, cpu | PASS, PASS, PASS |
| arm64 net-smoke on d4e0c66a | FAIL (meshscale timeout); identical at 680a6162 pre-K3/K4 → H13 |
| boot-r9-desktop / desktop evidence | NOT RUN (pending, serialized after x86 TCG) |
| x86_64 byte check | DONE: x86_64 kernel bytes change (B1, B2); boot-iso reproducible; no outputHash/owner check needed (CORR-02 rule) |
| x64 TCG boot-test q35/q35lowmcfg/q35net | PASS |
| x64 composed smoke/net-smoke/auth/tier1 | PRE-EXISTING FAILURE (identical at main 9fe5bde4) → H11; stash overflow fixed by 1c0334ce |

## Review notes for E4
- guitools `Rgba::over` truncates (C3 reused). generation.rs `read_current` parses pointer loosely (rio C5 is strict). B2 deviation: unpublish cuts links only when no other alias publishes same image.

## Owner decisions (later)
- 2026-12-15: x64 composed image exceeds the 64 MiB boot-module stash (x86_64/src/main.rs:86 MOD_STASH_SIZE / l.S:81 MODSTASHMAX, sized 2026-11-10 before ELF64 + Rust userland debuginfo). Owner chose option 1 now (strip/drop userland debuginfo in the x64 image; no kernel change) and option 3 as a SEPARATE follow-up (runtime-sized stash: copy the module to free physical memory by real length instead of a fixed 64 MiB .bss array).
- 2026-12-15: x86_64 kernel byte change rule: CORR-02 landed → green CI is the check (STATE.md Standing Owner Rules); arm64 kernel byte change needs quick pass (tier-1 HVF+TCG; smoke, net-smoke, cpu once on HVF).

## Follow-ups (outside this milestone)
- x86_64 runtime-sized boot-module stash (option 3 above).

## Live evidence (rio-side; pointer written by rc; r9-rebuild live blocked until K3)
Evidence: target/gates/desktop-evidence/iter3/ (1024x768, 1920x1080). Harness commits add34722, 9605b829, cb2333c2, 8f9fc88f.
PASS: classic capture; stage w/o pointer write unchanged; switch to example (same rio/rc PIDs, dark/border/shadow/85% unfocused/wallpaper, both resolutions); rollback (0 px diff); all 15 §5 mouse traces; hover-vs-focus wheel; rc select/cut/B2/B3 menus; corrupt config keeps last good + 1 diagnostic; missing wallpaper → solid, menu Reload; plan9 font + TGA; missing font → builtin; /dev/draw/mousex and #i/<id>/damage present.
FAIL/OPEN: windows not drawn below row ~255 after focus change with 3 windows; 4th window "pipe: no free fd pair"; acme autolaunch 9P header error; named client no repaint (likely the redraw bug); rc paste lands in undrawn area (NEEDS-OWNER after fix); run without extended input not done; guest r9-rebuild BLOCKED (K3).
Pre-existing (not milestone): kernel wstat missing (K3), fork offset sharing (K4), fbcons red/blue swap, wedgedbg serial flood.

## Tail-end task (owner request 2026-12-16)
| WP | Status | Ref |
|---|---|---|
| H1 userland vs Harvey C review | DONE — findings in H1-findings-{A,B,C,D}.md (A 18/21 ISSUE, B 37/58 + 6 extra, C 32/80, D 27/36); turned into H20.n — run after milestone closure work; checklist of 230 staged programs, 170 with a Harvey/9front counterpart to review (batch by crate, file servers/namespace tools first); findings become separate fix WPs | USERLAND-HARVEY-REVIEW.md |
| H2 acme text rendering | MERGED (69a309ae, d4b2c6e4): real text via r9-draw frame + Plan 9 fonts (/lib/font fallback builtin 12×16), Harvey layout/colours/scroll/selection, event-file handoff. Gaps: unimplemented builtins (Kill/Dump/Undo/Edit/Font…), tabs 8 not 4, single-line tags, no B2/B3 sweep colours, no autoscroll, wide glyphs clipped, full-window redraw (watch perf in H22); r9-draw .font loader rejects overlapping ranges (acme works around — fix in r9-draw fontfile) — acme's GPUI view draws placeholder quads; render real text (tags, body, scroll bars, selection) via the shell font stack (r9-draw fontfile/subfont, rio shellfont) or libframe-equivalent, matched against Harvey acme (wind.c, text.c, rows.c, cols.c, look.c, frame use in sys/src/libframe); include event-file handoff of external commands as Harvey does; verify live in rio | sys/src/libstd_r9/examples/acme/src/gpui_view.rs |
| H3 draw `d`/`D` wire conformance | RUNNING (with H5+H9; kernel diff for owner review before integration) — needs owner approval of the port/src diff before work (wire break): make `d` the Plan 9 45-byte two-point draw and `D` the 2-byte debug toggle (Harvey devdraw.c / man 3 draw), across port/src/devdraw.rs, r9-draw wire.rs encoder, r9term-draw oracle and every client encoder; ship kernel+userspace together; golden-byte tests vs Harvey layout (`b` parsing cleanup is H4) | port/src/devdraw.rs, sys/src/lib/r9-draw/src/wire.rs, tools/r9term/crates/r9term-draw |
| H4 kernel `b` parsing cleanup | QUEUED — needs owner approval of the port/src diff; after the userspace `b` canonical fix has landed: make 51-byte `b` canonical-only in port/src/devdraw.rs parse_alloc/packet_len (Harvey devdraw.c:1466-1478 offsets), remove the padded form, the 49-byte "classic" form and `looks_like_alloc51` guessing (today canonical is chosen only if bytes 10..14 are one of five known chans, so canonical XRGB32 etc. are mis-parsed); honour screenid/refresh as Harvey does; golden-byte kernel tests from Harvey layout; confirm no remaining padded encoders tree-wide first | port/src/devdraw.rs:1718-1771, DRAW-PROTOCOL-AUDIT.md |
| H5 draw channel codes + pixel byte order | RUNNING (with H3+H9) — owner approval of port/src diff needed; land together with H3 (one kernel+userspace wire step): Plan 9 chan codes (fix RGB24 0x081828, accept XRGB32/GREY8/CMAP8, drop r9 shorthands 0x4444/0x0444/0x0008), ctl reports proper chan strings not "4444", one canonical pixel byte order across kernel (RGBA today), r9term oracle (BGRA) and apps (guitools/games/domctl send BGRA → red/blue swapped; fbcons swap likely same cause) | DRAW-PROTOCOL-AUDIT.md items 2–3 |
| H6 kernel draw semantics | QUEUED — owner approval needed: note the kernel's GPU host-blit only runs when mask is None, so it stopped firing once r9-draw sends libdraw's opaque 1×1 mask (501edcc4) — make host-blit accept an opaque replicated mask; replicated images sample whole tile (not top-left pixel), honour source clipping, premultiplied-alpha blending as Plan 9, full compositing op set (12 ops), reset op after GPU draw path | DRAW-PROTOCOL-AUDIT.md item 6, port/src/devdraw.rs |
| H7 draw file formats | QUEUED — owner approval needed: let ctl verbs (e.g. `composite on`) go through the init fd / accept Plan 9 ctl semantics so r9-draw needs no separate `<n>/ctl` open; 20-byte refresh records with image id and blocking reads, colormap as 256 text lines, 4-byte image-id ctl writes, `r` readback / data read | DRAW-PROTOCOL-AUDIT.md item 8 |
| H8 missing libdraw opcodes | QUEUED — owner approval of port/src diff needed; implement the Plan 9 draw messages r9's kernel lacks, against Harvey devdraw.c + man 3 draw, with r9-draw encoders and r9term oracle support: screens/windows A (allocate screen), F (free screen), S (use public screen), t (top/bottom windows), and window refresh semantics; font cache i (init font), l (load char), s (string), x (string with bg); primitives L (line), p (poly), P (fill poly), e (ellipse), E (fill ellipse); plus r (readback) if not covered by H7; golden-byte + pixel tests vs Harvey memdraw semantics; sequence after H3/H5/H6 | DRAW-PROTOCOL-AUDIT.md item 5 / opcode table |
| H9 fbcons red/blue swap | RUNNING (with H3+H5) — fbcons draws with red and blue swapped (title bar meant (30,48,68), screendump shows (68,48,30); seen in live evidence iter1/iter3 01-login-prompt.png); find whether fbcons packs BGRA into a kernel that stores RGBA (same split as H5) or its own framebuffer path is wrong; fix userspace if fbcons-local, otherwise land with H5's canonical byte order; pixel test + live screendump check | sys/src/libstd_r9/examples/fbcons, DRAW-PROTOCOL-AUDIT.md item 3 |
| H10 kernel debug serial flood | MERGED (eb470635, arch-only): debug=fault,wedge bootarg; wedge dump once per boot, off by default on dev_gpu; NEEDS arm64 quick pass + boot-r9-desktop + x64 smoke re-run (kernel bytes) — `wedgedbg:` idle-wedge process dumps (aarch64/src/proc.rs ~:3074, also x86_64/src/proc.rs, port/src/devcons.rs) repeat every ~100 s on an idle desktop, and per-fault `fault: text/rodata/bss page-in` lines (aarch64/src/fault.rs ~:428) print on every demand page-in, flooding the serial console and evidence logs; gate them behind a debug/boot flag or rate-limit (keep the wedge detector's value for gates that rely on it — check nix/gates/*.sh for consumers first); port/src part needs owner approval, arch parts do not | aarch64/src/{proc,fault}.rs, x86_64/src/proc.rs, port/src/devcons.rs |
| H11 x64 composed gates failing on main | QUEUED — PRE-EXISTING (identical at 9fe5bde4+1c0334ce and HEAD): smoke cpu leg times out at cpu-keyfs-ok and auth at keysread (both an hmntgen /mnt pipe wedge), net-smoke dhcp recv timeout, tier1 T1-FAIL nm + fpprobe. Depends on H16 (venue check); then root-cause DHCP, nm, fpprobe (hmntgen wedge is H12) | logs: scratchpad x64base-out/, x64fix/ |
| H12 hmntgen /mnt pipe wedge | ROOT-CAUSED (H12-hmntgen.md): Rust mntgen mounts then joins its server thread and never exits (mntgen.rs:223-249) vs Harvey postmountsrv fork+exit; regression from wave2c swap 2670fdad/8c1cda9f (2026-12-12). Userspace fix MERGED (eae30632 mntgen, a540154a paqfs; re-exec child pattern, crates forbid unsafe so no raw fork). NOT yet verified on target. Same blocking shape remains in coreutils srv and fossilsrv (H20.2). Next blocker: hkeyfs → auxtools.elf has no keyfs (H1-A). Re-run smoke/auth/services x64 after fix — PRE-EXISTING on main: under x64 composed gates `/bin/hmntgen /mnt` (pid 19, child 20 in smoke cpu leg; pids 13/14 under auth-sweep.rc) blocks on a pipe and wedges cpurc/auth (smoke cpu-keyfs-ok and auth keysread timeouts). Reproduce on arm64 too; compare hmntgen (coreutils mntgen) with Harvey sys/src/cmd/mntgen.c (9P server on a pipe/srv, mount semantics) per H1's acme-class checklist; re-test after K3 (wstat) and K4 (shared offsets) since pipe/offset semantics changed; inspect wedgedbg dumps for the blocked syscall; fix userland or propose kernel change (port/src needs approval) | logs: scratchpad x64base-out/gate-smoke-smp1.log, gate-auth.log |
| H13 arm64 net-smoke meshscale timeout | QUEUED — NOT caused by K3/K4: control at 680a6162 (pre-K3/K4) times out identically at `cat '#e/meshscale'`; next bisect between 9fe5bde4 (base) and 680a6162 to see whether B1/B2 or earlier. `nix run .#boot-r9-net-smoke` on integrated HEAD d4e0c66a (with K3+K4) TIMEOUT at stage `meshscale`; guest idle with rc -i waiting on cons (capture target/gates/smoke-r9-net/smoke-r9-net.log). Control run at 680a6162 (pre-K3/K4) in progress: if it passes, this is a K3/K4 REGRESSION and must be fixed before milestone closure (not tail-end); if it fails identically, bisect earlier (base 9fe5bde4) and root-cause the meshscale stage | target/gates/smoke-r9-net/, scratchpad netbase.log |
| H14 guest r9-rebuild live rerun | RUNNING (after H15, same agent) — unblocked by K3 (wstat/rename, integrated 8d8049f8) and K4 (shared offsets, b807447e). Rerun the desktop evidence harness (`R9_EVIDENCE_QEMU_DISPLAY=none nix develop --command bash nix/gates/desktop-evidence.sh`) driving the REAL guest `r9-rebuild` instead of rc-written pointers: `install`, `build` (no visual change, current unchanged), `switch` (same rio/rc PIDs, new pixels, "session reload pending" output), `switch --apply` (no rio spawn/stop, unchanged units not restarted), `rollback` (classic restored), plus guest `mv`/rename EEXIST check and `{echo aaaa; echo bb} >/tmp/x` offset check. Depends on H15 (acme harness fix). Milestone §7 live-script item; record results in the Live evidence section | nix/gates/desktop-evidence.sh, xtask/fixtures/desktop/evidence/ |
| H15 desktop evidence harness vs acme | RUNNING — since acme became a real rio client (it owns its window and reads keyboard/mouse itself), the harness's step that types `r9ev` commands into the focused window after login lands in acme when `autolaunch=acme` (nix/gates/desktop-evidence.sh ~:476; previously misread as 9P "bad length"). Fix: open/select a dedicated rc window (rio menu New, or focus the startup rc window) before typing guest commands, or stage evidence configs with autolaunch empty and add a separate acme-autolaunch check that only screenshots the acme window; verify acme draws in its window (shot) and that no r9ev command reaches acme | nix/gates/desktop-evidence.sh, xtask/fixtures/desktop/evidence/ |
| H16 x64 TCG venue check | QUEUED — the x64 composed-gate failures (H11/H12) were only ever seen in Docker Desktop amd64 under Rosetta with TCG; run boot-r9-smoke-x64 (R9_SMP=1), net-smoke-x64, auth-x64 and tier1-x64 at main 9fe5bde4+1c0334ce and at HEAD on a native amd64 Linux host (KVM and TCG) or in CI, and compare signatures with scratchpad x64base-out/ and x64fix/; classify each failure as venue (Rosetta/Docker/TCG timing or emulation) vs userland/kernel; feeds H11/H12 and H17 | logs: scratchpad x64base-out/, x64fix/, x86check/ctr/ |
| H17 x64 composed gate venue docs | QUEUED — after H16: document the supported venue(s) for the x64 composed gates (boot-r9-smoke-x64, net-smoke-x64, auth-x64, tier1-x64): host OS/arch, KVM vs TCG, Docker/Rosetta caveats, required nix setup, R9_SMP/R9_ACCEL settings, expected durations and timeouts, how to run one QEMU at a time, cleanup; record known venue-only failures; update the gate scripts' headers, docs/ gate guide (find the existing one) and .planning/STATE.md practical notes; include the container setup script used in this milestone (scratchpad x64base-out/setup.sh) if it is the recommended path | nix/gates/smoke-r9-x64.sh et al., docs/ |
| H18 rio per-process fd limit | MERGED (34aea146 kernel, ae6bfc40 std, 8da7f394 srvtest fd-many-pipes): MAX_FDS=100, ~23.4 KiB/table; NEEDS arm64 quick pass + std-r9 gates (now 29 checks). Investigation: Harvey NFD=100, growable table DELTAFD=20 up to 5000; implementing option (a) MAX_FDS 32→100 (arch + std overlay, ~18 KB/fd group); option (b) growable FdGroup is H23 — rio hit "pipe: no free fd pair" starting a 4th window: the kernel allows 32 fds per process (`MAX_FDS`, aarch64/src/proc.rs:105; check x86_64 and port/src/fdgrp.rs). Mitigated in rio (4367a330: 3 fds/window instead of 5, ~6 windows). Follow-up: compare with Harvey's fd limits/growable fd table (sys/src/9/port/chan.c, sysfile.c newfd/growfd) and decide whether to raise or make the table growable (arch-only edits need no approval; port/src does); add a live test opening ≥8 windows (residual leak is H19) | aarch64/src/proc.rs:105, sys/src/libstd_r9/examples/rio |
| H19 rio residual window fd leak | MERGED (2be317da): single rio srv attached by winid, deleted-window errors, shell-exit by process wait; NEEDS live check (first shared-mount use); not done: hangup note to window note group (needs devproc notepg, port/src approval) — after 4367a330 a closed rio window whose background children (e.g. `cmd &` started from that rc) keep running can keep the window's server-side fd (and /srv entry/pipe end) alive, so fds and per-window state are not reclaimed until those children exit. Compare with Harvey rio's window teardown (sys/src/cmd/rio/wind.c wclose/wclosewin, xfid.c, fsys.c: hangup, deleted windows answering reads with errors) — rio should hang up the window's fids (return EOF/errors to remaining clients) and release its own fds at close; RED test with a fake child holding the fd; live check: open/close 20 windows with a lingering background child each, fd count stays bounded | sys/src/libstd_r9/examples/rio/src/{desktop,windev}.rs |
| H20 H1 Harvey review findings | QUEUED — grouped into H20.1–H20.11 below (themes across batches); fix order suggestion: H20.4 (staging, cheap, unblocks gates), H20.2+H20.3, H20.7 listen/DHCP, H20.1, H20.6, H20.8, rest. Each confirmed H1 finding (ISSUE rows in USERLAND-HARVEY-REVIEW.md) becomes a sub-task H20.n here with program, Harvey reference, defect class, fix scope (userspace vs port/src approval) and test plan; known so far: acme (stdio 9P fixed; text rendering = H2; event-file handoff in H2) | USERLAND-HARVEY-REVIEW.md |
| H20.1 stdio-9P servers (acme-class) | QUEUED — cs, dns (+csquery/dnsquery in-process), ftpfs, httpfile, webfs, upas fs, nntpfs, playlistfs, jukefs, fstools (9660srv/cdfs, dossrv, ext2srv, srvfs, partfs, archfs, wikifs, pipefile -i): serve on pipe + post /srv + mount like Harvey (ramfs pattern), keep -i for stdio | H1-findings-B,D.md |
| H20.2 daemonisation / foreground blocking | QUEUED — mntgen (H12 fix running), paqfs, srv, listen1 one-shot: fork/detach like lib9p postmountsrv | H1-findings-A,B,C.md |
| H20.3 /srv posting lifetime | QUEUED — posted /srv entries vanish when poster's fd closes (std/overlay post helper); srv entry mode 0600; discover writes text into /srv | H1-findings-A,C,D.md |
| H20.4 staged-but-unimplemented binaries | QUEUED — ~33 auth names → auxtools.elf without handlers (authsrv/tcp9902, keyfs, login, none, passwd, wrkey, converters), exportfs stub, plumb/plumber → guitools.elf on amd64, hrip with no rip, traceroute/snoopy/ppp*/6in4/rarpd no-op exit 0, time/syscall/p/idiff/units/calendar stubs; stop staging over Harvey C or implement | H1-findings-A,B,C,D.md |
| H20.5 namespace/proc semantics | QUEUED — init loses cpurc ns/env (copy vs share), init stops at first failing /lib/namespace line, newns no-op, mount without -n refuses (no noauth fallback), rio lacks /srv/rio.$user.$pid,$wsys,/mnt/wsys, text/wdir/cursor/screen files; kernel: /proc/n/ns missing, ctl `kill` verb, status user always glenda, RFNOMNT (port/src → approval) | H1-findings-A,C.md |
| H20.6 security | QUEUED — secstored no auth, rexexec no auth on 17007, telnetd/rlogind echo only, ftpd default ftp/ftp, imap4d default glenda/empty password | H1-findings-A,B.md |
| H20.7 networking correctness | QUEUED — listen/listen1 ignore dialstring+service dir, port 7, run sh; ipconfig DHCP tears down reply conv and never renews (likely H11/H13 net-smoke); import/rx not exportfs-based; std refuses hostnames; devip clone reuses bound conv (port/src/devip/conv.rs:424 → approval) | H1-findings-B.md |
| H20.8 file-ops on r9 | QUEUED — mv cross-dir rename data loss + deletes non-empty target; touch fails (std no set_times; also cp -x/fcp -x/mv fallback lose mtime); lock leaves lock file, no DMEXCL; chmod clears DMAPPEND/DMEXCL/DMTMP; mkdir -m drops DMDIR; tar loses modes, rejects keys | H1-findings-C,D.md |
| H20.9 streaming filters | QUEUED — head grep sed uniq tr awk ed bc dc dd file buffer to EOF; read over-consumes stdin; awk missing functions/getline/system; diff -e; du qid dedup; walk invented fields; test -older/-t; chgrp numeric ids | H1-findings-C.md |
| H20.10 GUI/apps conventions | QUEUED — games: B3 quits, no menus/arrows (sudoku/mahjongg/memo unplayable); awd wrong program (PPM vs /dev/acme/ctl); image tools direction reversed; mp3enc silence, mp3dec not PCM; cpu not a client (no /mnt/term); sam no samterm; plumber stub | H1-findings-A,D.md |
| H20.11 dev tools | QUEUED — mk: no rc -e, lists flattened, expands recipes itself, no `{...}; yacc %union/error recovery; lex -t/-9 | H1-findings-D.md |
| H21 live run without extended input | QUEUED — design §7 live script requires repeating the input traces "without extended input": boot the desktop evidence venue with a kernel lacking `/dev/draw/mousex` (pre-B1 kernel, e.g. built from 9fe5bde4/daad0155 kernel sources with the current userland, or a build flag that disables the mousex node) and verify: rio falls back to legacy /dev/mouse (PointerSource fallback) with one "modifier bindings ignored" warning; modifier-triggered bindings (ctrl+right etc.) are ignored; physical and timed multi-button bindings (left+right=middle, held paste/cut chords) still work; wheel behaviour on a kernel without wheel pulses; no stuck buttons. Record mousetrace output and screenshots; compare with the extended-input run in iter3 | nix/gates/desktop-evidence.sh, target/gates/desktop-evidence/ |
| H22 acme live check | QUEUED — after H15 (harness no longer types into acme): boot the desktop evidence venue with `autolaunch=acme` and verify live that acme attaches to its own rio window via /dev/winname and draws in it (screenshot; placeholder quads acceptable until H2), resize relayouts it, mouse chords/wheel reach it, `/mnt/acme` is served on its internal pipe (from an rc window: a command run by acme sees /mnt/acme mounted and bound over /mnt/wsys and before /dev — e.g. middle-click `ls /mnt/acme` and check +Errors), `Exit` quits cleanly, and no 9P appears on stdio; record evidence in the Live evidence section | sys/src/libstd_r9/examples/acme, nix/gates/desktop-evidence.sh |
| H23 growable fd table | QUEUED — owner approval of the port/src diff needed. Replace the fixed `FdGroup<const N>` (port/src/fdgrp.rs; heap Vec sized to N=MAX_FDS) with a growable table matching Harvey semantics (start small, grow in steps like DELTAFD=20, hard limit like 5000, lowest-free allocation, fork copies only up to maxfd — Harvey sysfile.c growfd/newfd, pgrp.c dupfgrp, portdat.h). MUST use r9's own data structures (ds/ crate) rather than an ad hoc grow-and-copy Vec: e.g. `ds::roaring::RoaringBitmap` for the free/occupied fd set (lowest-free via min, maxfd via max) and the `ds::slab` chunked/slot patterns, consistent with the v3.0 compendium's Sharded Generational Slab `FidTable` design (docs/plan_r9_architecture_code_compendium_v3_0.md §4, ds/src/slab.rs); if a ds structure needs a small extension, do it in ds/ with its own tests. Keep K4 shared-offset semantics, op_ref/op_done, deep_copy and migration snapshots (MAX_SNAP_FDS 4096) working; tests for growth across step boundaries, fork sizing, hard limit, lowest-free reuse, ≥100 fds, SMP/lock behaviour (no allocation surprises under the fd-group lock) | port/src/fdgrp.rs, ds/src/{roaring,slab}.rs, Harvey sys/src/9/port |

## Draw wire-format deviations (found 2026-12-16)
- Step 1 userspace fixes approved 2026-12-16 and MERGED (2c5add56..6b8190c3) (opaque mask, op enum, oracle framing, compressed image/subfont, single ctl fd). Kernel steps 2–4 → H5–H7; `d`/`D` → H3; `b` parse cleanup → H4. Missing C-libdraw opcodes (A S F t i l s x L p P e E) → H8.
- `b` alloc: r9-draw/r9term/test packets used a padded layout (chan@14, 12-byte clip) vs Plan 9/Harvey canonical (chan@10, 16-byte clip). Userspace fix in progress (no approval needed; kernel already accepts canonical).
- PROPOSED (needs owner approval, port/src): drop the padded/49-byte `b` forms and layout guessing from port/src/devdraw.rs parse_alloc/packet_len once userspace is canonical.
- PROPOSED (needs owner approval, wire break): `d` is 37-byte one-point in r9 vs 45-byte two-point in Plan 9; r9 repurposes `D` (Plan 9 debug toggle) as the 45-byte draw. Candidate for the H1 Harvey-conformance follow-up.

## acme (owner direction 2026-12-16)
- Merged: acme is a rio client serving /mnt/acme on an internal pipe; commands run in an RFNAMEG namespace with /mnt/acme mounted, bound over /mnt/wsys and before /dev (Harvey fsys.c model). No stdio 9P. Not yet seen live.
- Open: acme view renders placeholder quads, not text (pre-existing GPUI view gap); external commands are not handed to an open event-file client as Harvey does. Evidence harness must stop typing rc commands into the autolaunched acme window.

Sequencing: H4, H6, H7, H8 wait on H3+H5 (all port/src/devdraw.rs). H13, H21, H22 wait for QEMU (H14 running). H16/H17 need a native amd64 Linux host or CI (not available here). H20 waits on H1.

## RESUMPTION (written 2026-12-16 at ~65% orchestrator context)
Branch `feat/declarative-desktop` (NOT pushed; no push approved). Integrated: all milestone WPs A1–A8, B0–B2 (+wheel carry), C1–C6, D1–D6, E1–E3, K3, K4, draw `b` canonical + step-1 userspace fixes, acme rio-client rework, x64 image strip, rio live fixes. Owner approvals recorded above and in B1/B2/K3-K4 proposal docs.
Active agents and their worktree branches (merge each after reviewing diff + tests; port/src diffs → owner review BEFORE merge):
- H15→H14 harness acme fix + live guest r9-rebuild — branch worktree-agent-a163e06387cb20467 (QEMU user; serialize others)
- H1 batches B/C/D — read-only, write H1-findings-{B,C,D}.md in main checkout (A done)
- H2 acme text rendering — worktree-agent-a273e6d1dc4002e8c
- H3+H5+H9 draw d/D + chan codes + byte order + fbcons — worktree-agent-ab8152c3c9a7e50bc (kernel commits need owner review)
- H10 debug serial flood — worktree-agent-a4fc3504be530dfb7 (port/src part needs owner review)
- H12 mntgen detach fix — (new worktree agent, branch worktree-agent-a01072de4db029b37)
- H18 MAX_FDS 32→100 — worktree-agent-a97d85955ad323293 (arch-only; then arm64 quick pass)
- H19 rio window teardown — worktree-agent-a1ae167a830edbfd7
Find exact branches with `git worktree list`.
Next steps: merge finished agents; after each kernel-byte change run arm64 quick pass (smoke, tier-1 HVF+TCG, net-smoke, cpu) one QEMU at a time; then H13 bisect (9fe5bde4..680a6162), H21, H22 (QEMU); H4/H6/H7/H8 after H3+H5 (devdraw.rs serial); H20 from H1 findings; H16/H17 need native amd64/CI; H23 growable fd table on ds/ (needs approval). Final: completion report (design §15 format) with outstanding items.
