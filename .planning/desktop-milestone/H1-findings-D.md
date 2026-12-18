# H1 findings, batch D: games, guitools (awd and image tools), devtools, archivetools, doctools, fstools, audiomux/beacon/discover

Read-only review, 2026-12-16. r9 paths are relative to `sys/src/libstd_r9/examples/` unless they start with `port/` or `xtask/`. References: Harvey `harvey/sys/src/...` (**H**) and the 9front donor `harvey/.build/9front-donor/sys/src/...` (**9F**).
The motivating class is acme's: a port that speaks 9P on stdio, or never becomes a rio/libdraw client, or diverges from the reference process/namespace model. Only substantive defects are listed.

Note: Harvey *does* have the music suite (`H games/music/{jukefs,playlistfs,jukebox,juke.rc}`). USERLAND-HARVEY-REVIEW.md lists jukebox, jukefs and playlistfs as "r9-only", but they are not.

## Summary table

| Crate | Program | Status | One-line |
|---|---|---|---|
| games | playlistfs | **ISSUE** | 9P on stdio. No pipe+mount on /mnt, no `-s` /srv post, wrong file set |
| games | jukefs | **ISSUE** | 9P on stdio. No /mnt/juke, no map database, serves silent placeholder MP3s |
| games | jukebox | **ISSUE** | prints text. Harvey's is a libdraw GUI client of /mnt/playlist, /mnt/playctl and /mnt/juke |
| games | mp3enc | **ISSUE** | outputs silence of the same length as the input (data loss) |
| games | mp3dec | **ISSUE** | prints a summary to stdout and never writes PCM to stdout, so `mp3dec <x >/dev/audio` breaks |
| games | 4s, 5s | **ISSUE** | B3 quits. Mouse play is missing, the key map differs from xs.c, and pause is missing |
| games | xs | OK (N/A) | not a 9F program (xs.c is the shared engine). The alias to 5s is harmless |
| games | sokoban | **ISSUE** | arrow keys ignored, no B1 route-walk, no B2/B3 menus, B3 quits |
| games | sudoku | **ISSUE** | window is draw-only: no input, no menus |
| games | mahjongg | **ISSUE** | window is draw-only: no input, no menus, non-classic layout |
| games | memo | **ISSUE** | no window at all, although `render_memo` exists |
| games | life | **ISSUE** | ignores 9F `.`/`x` pattern files and the `/sys/games/lib/life/` lookup |
| games | catclock | ISSUE (low) | shows a fake time that runs 60x fast from `-h/-m`, not wall time |
| games | blabs | **ISSUE** | wrong program: Markov text. 9F blabs is a libdraw animation |
| games | ana | **ISSUE** | inverted CLI: dictionary comes from stdin, word from argv. 9F reads words from stdin, dictionary from /sys/games/lib/anawords |
| games | festoon | ISSUE (low) | plain text with a hard-coded date. 9F emits `troff -mm` source |
| games | juggle | OK | rio client, ticks, resize handled |
| guitools | awd | **ISSUE** | wrong program: writes a PPM to stdout. H writes `name`/`dumpdir` to /dev/acme/ctl. Staged as /amd64/bin/awd |
| guitools | png jpg gif bmp ppm tga ico yuv v210 | **ISSUE** | direction inverted: they encode *into* the format. H decodes the format to display it, or with `-9`/`-c`/`-t` writes a Plan 9 image |
| guitools | topng togif toppm toico | **ISSUE** | direction inverted: they decode the format into a Plan 9 image. H reads a Plan 9 image and writes the format |
| guitools | page vt stats winwatch faces lens gview screenlock mug kbmap | **ISSUE** | never rio clients. They render a PPM from stdin text, and never read /dev/sysstat, /dev/wsys or /mail/fs |
| guitools | vncv vncs | **ISSUE** | RFB over stdio and a PPM out. H vncv dials tcp!host!5900+n and draws |
| guitools | colors clock mclock | OK | real rio clients: /dev/winname attach, 'r' reattach, /dev/mouse, /dev/cons with rawon. Pixel order caveat in the cross-cutting section |
| guitools | plumb, plumber (batch A) | note | staging defect: amd64 stages guitools.elf as /amd64/bin/plumb and plumber, but `guitools::canonical` knows neither name, so both print "unknown tool" |
| devtools | mk | **ISSUE** | rc runs without `-e`, lists are flattened into env, recipes are pre-expanded textually, no backquote |
| devtools | yacc | **ISSUE** | parser skeleton: no `error` recovery, `yyval = 0` breaks `%union`, uses stdio.h rather than u.h/libc.h, rejects `-D`/`-s`/`-S` |
| devtools | lex | **ISSUE** | `-t` (stdout) silently ignored and `-9` rejected. Always writes an extra `.rs` file |
| devtools | cpp | OK (minor) | `-M` ignored, `-+` rejected (matches `+` only) |
| devtools | nm | OK (minor) | ELF64 and a.out both work. `-s` means "symdef" (H: no sort) and `-h` is ignored |
| archivetools | tar | **ISSUE** | on target_os=r9 modes are never recorded or restored. Keys T, m, R, r, u, g, P are rejected. Absolute paths abort the extract instead of being made relative |
| doctools | all 24 | N/A | not staged. No /dev, /srv or draw surface (lp spools to a directory) |
| fstools | 9660srv/cdfs dossrv ext2srv srvfs partfs archfs wikifs pipefile | **ISSUE** | acme class: 9P on stdin/stdout only. No /srv post, no mount, image read whole into memory and read-only |
| fstools | others (fdisk prep mkfs mk9660 ...) | N/A | offline image tools, no namespace surface. hexportfs is batch A |
| audiomux | audiomux | ISSUE (low) | `serve` is 9P on stdio only (r9-only, not staged). Analogue: 9F mixfs binds over /dev |
| beacon | beacon | OK | /net/udp/clone conversations and /mnt/factotum/rpc, both Plan 9 idiom |
| discover | discover | **ISSUE** | writes status *text* to `/srv/<name>.status`, which devsrv rejects ("not an fd number") |

**Counts (36 rows):** ISSUE 27: 24 substantive, plus 3 low (catclock, festoon, audiomux). OK 6: xs, juggle, colors/clock/mclock, cpp (minor), nm (minor), beacon. N/A 2: doctools, offline fstools. Note 1: the plumb staging defect, handed to batch A.

## Ranked top issues

1. **playlistfs / jukefs: 9P over stdio** (same class as acme). Rank 1.
2. **fstools file servers: 9P over stdio** (9660srv, dossrv, ext2srv, srvfs, partfs, archfs, wikifs). Rank 2.
3. **mp3enc writes silence**, and jukefs serves placeholder audio. Data loss. Rank 3.
4. **awd is the wrong program.** It is staged on amd64 and breaks acme `win`'s cd hook. Rank 4.
5. **mk recipes run without `rc -e`, and lists are flattened.** Every multi-line recipe ignores intermediate failures. Rank 5.
6. **Image tools: direction inverted** (png vs topng). Rank 6.
7. **tar loses file modes on r9.** Rank 7.
8. **Game input model:** B3 quits, no menus, no arrow keys, and sudoku/mahjongg/memo cannot be played. Rank 8.
9. **discover status projection** is written into devsrv. Rank 9.
10. **yacc/lex flag and skeleton incompatibilities.** Rank 10.

## Details

### D1. playlistfs: 9P over stdio, wrong file set (ISSUE, rank 1)
- **Class:** process/namespace/9P model, the same as acme.
- **r9:** `games/src/tools.rs:64-69` calls `serve(&mut Stdio, ...)`, and `Stdio` (`tools.rs:77-93`) is stdin/stdout. `games/src/jukefs.rs:526-531` is `r9_9p::serve(conn)`. The file set is `ctl playlist index now state tracks/` (`jukefs.rs:240-257`). A write to `playlist` replaces the list (`jukefs.rs:445-448`).
- **Reference:** `H games/music/playlistfs/main.c:76-93`: pipe, `procrfork(srv)`, optional `post("/srv/playlist.<s>")`, then `mount(srvfd[1], -1, "/mnt", MBEFORE)`. `-m mntpt`, `-s srvname`, `-d`. Files are `playctl playlist(DMAPPEND) playvol playstat` (`fs.c:17-23`). playctl reads block until the state changes, and a player proc writes /dev/audio (`player.c`). juke.rc expects `/mnt/playlist` (`juke.rc:40-58`), and jukebox opens `/mnt/playlist`, `/mnt/playctl` and `/mnt/playvol` (`jukebox/playlist.c:11-14`).
- **Impact:** run from rc, it writes 9P frames to the terminal and blocks on stdin. Nothing appears in /mnt, and no H client can talk to it. It never plays audio.
- **Fix scope:** userspace, in the games crate. Follow the ramfs model (`ramfs/src/main.rs:169-181`: `io::pipe` + `post_service` + mount, with `-i` for stdio). Rename and reshape the files to playctl/playlist/playvol/playstat, give playlist append semantics with an OTRUNC reset, and make playctl reads blocking. Wire `audio::AudioDevice` (`audio.rs:183-199`, currently unused) into a player thread.
- **Test:** an r9 smoke test: `playlistfs -s t; test -e /srv/playlist.t; echo /x.mp3 >>/mnt/playlist; cat /mnt/playlist; echo play >/mnt/playctl; cat /mnt/playstat`. Host: Topen(OTRUNC) on playlist clears it, and a second write appends.

### D2. jukefs: 9P over stdio, fake tree (ISSUE, rank 1)
- **Class:** 9P/namespace.
- **r9:** `tools.rs:58-63` serves on stdio. `jukefs.rs:96-122` builds `/music/<artist>/<album>/<title>.mp3` from a playlist file, and the file bodies are `encode_silence_placeholder` (`jukefs.rs:111-115`, `audio.rs:278-280`).
- **Reference:** `H games/music/jukefs/server.c:101-179`: the map database argument (DEFAULTMAP), `-s` posts `/srv/jukefs.<s>`, mounts on `/mnt` MBEFORE, and serves `juke/` (`fs.c:223`). The client uses `/mnt/juke` (`jukebox/client.c:9`).
- **Impact:** unusable as a service. Audio content is silence.
- **Fix scope:** userspace. Pipe+mount+post, the `juke` root, parse the H map format, and serve real files (or `path` references) instead of placeholders.
- **Test:** `jukefs -s u map; test -d /mnt/juke; ls /mnt/juke`.

### D3. jukebox: not a GUI client (ISSUE)
- **r9:** `tools.rs:564-576` prints the track list and "now".
- **Reference:** `H games/music/jukebox/music.c` (libdraw, `/mnt/wsys`), `playlist.c:11-14`, `client.c:9`.
- **Impact:** the juke workflow is absent.
- **Fix scope:** userspace, after D1 and D2. A rio client over /mnt/playlist, /mnt/playctl and /mnt/juke.
- **Test:** with D1 mounted, a scripted /dev/mouse click on "play" writes `play` to playctl.

### D4. mp3enc encodes silence; mp3dec stdout contract (ISSUE, rank 3)
- **Class:** behaviour/data.
- **r9:** `audio.rs:328-334` makes `wav_to_mp3` return `encode_silence(ms)`. `tools.rs:539-553`. For mp3dec, `tools.rs:519-536` writes PCM only with `-o`; otherwise it prints `frames N duration ...` to stdout.
- **Reference:** `9F cmd/audio/mp3enc` (LAME). `9F cmd/audio/mp3dec/main.c:51` `output()` streams PCM to stdout (`mp3dec <f.mp3 >/dev/audio`, as zuke and play use it).
- **Impact:** mp3enc silently destroys user audio. `mp3dec | audio` pipelines get text.
- **Fix scope:** userspace. mp3enc: refuse ("not implemented") until a real encoder exists, so it never emits silence. mp3dec: make PCM on stdout the default and move the summary behind a flag (e.g. `-i`).
- **Test:** host: `mp3enc` on a non-silent WAV must not produce all-zero frames (or must fail). `mp3dec <t.mp3 | wc -c` equals the samples × 4.

### D5. awd: wrong program (ISSUE, rank 4)
- **r9:** `guitools/src/tools.rs:366-370` writes a PPM "awd_image" to stdout. Staged by `xtask/manifests/amd64/cpu.toml:88-92` (replaces Harvey's awd).
- **Reference:** `H cmd/awd.c:23-37`: open `/dev/acme/ctl`, exit 0 silently if absent, then write `name <cwd>/-<label|rc>` and `dumpdir <cwd>` as single writes.
- **Impact:** acme `win`'s rc `cd` function calls awd, so every cd in a win window dumps binary PPM into the window and never updates the tag.
- **Fix scope:** userspace. Replace it with a ~15-line implementation, the same as H.
- **Test:** host: with a fake `/dev/acme/ctl` file, `awd foo` in /tmp/x writes exactly `name /tmp/x/-foo\n` and `dumpdir /tmp/x\n`. With no ctl, it exits 0 with no output.

### D6. Image codecs: direction inverted (ISSUE, rank 6)
- **r9:** `guitools/src/tools.rs:35-38`. `png`/`jpg`/... call `encode_tool`, which decodes anything and **encodes to that format** (`124-130`). `topng`/... call `decode_tool`, which **decodes that format** and writes a Plan 9 image (`132-137`).
- **Reference:** `H cmd/jpg/png.c:54-91`: `png file` decodes and displays. `-9` gives an uncompressed Plan 9 image, `-c`/`-t`/`-3` a compressed one, `-d` no display. `H cmd/jpg/topng.c:13,59`: `readmemimage` (a Plan 9 image) in, PNG out.
- **Impact:** plumbing rules and pipelines (`png -9 x.png | page`, `topng <screen >x.png`) produce the wrong format in the wrong direction. Viewing images in rio never happens.
- **Fix scope:** userspace. Swap the semantics, add the `-9 -c -t -3 -d -k -e -v` flags, and make the no-flag case a rio client (reuse `run_win_gui`).
- **Test:** host: `topng < plan9.img | png -9` gives back the same pixels. `png -9 x.png | head -c 11` is a chan string.

### D7. guitools accessories are not rio clients; vnc over stdio (ISSUE)
- **r9:** `guitools/src/tools.rs:224-364` and `448-501`. page, vt, stats, winwatch, faces, lens, gview, screenlock and mug read stdin or args and write PPM or text. stats parses stdin text (`316-326`) instead of /dev/sysstat and /dev/swap. winwatch parses stdin (`328-339`) instead of /dev/wsys. vncv/vncs speak RFB over stdin/stdout (`448-501`).
- **Reference:** `H cmd/page/page.c:220` initdraw. `H cmd/stats.c:30-36` /dev/swap and /dev/sysstat. `H cmd/winwatch.c:75-83` /dev/wsys/N/label. `H cmd/vnc/vncv.c:61,117,135` netmkaddr/dial tcp, then initdraw.
- **Impact:** none of these work as desktop programs on r9. Only `guitools <tool>` is staged on arm64, so the exposure is limited for now.
- **Fix scope:** userspace, per tool. The colors/clock pattern (`run_win_gui`, `tools.rs:519-607`) is the template. vncv needs /net/tcp dial (see beacon/discover `open_tcp`).
- **Test:** for each tool, an r9 desktop-evidence check that `/dev/winname` attach plus one `v` flush happens, and that stats changes when /dev/sysstat changes.

### D8. Games input model diverges from 9F (ISSUE, rank 8)
- **Class:** GUI client conventions (mouse buttons and menus).
- **r9:** in `games/src/tools.rs:177` any B3 press exits every game. Block games: the keys at `201-213` map `j` to down and `z` to rotate-ccw, Esc quits, there is no pause and no mouse play. Sokoban (`326-356`): h/j/k/l and w/a/s/d only, no arrows, no `p` for the previous level, no B1 route-walk, no menus. Sudoku and mahjongg pass `|_, _| false` (`372`, `383-387`), so the window is display-only. Memo has no window (`462-466`) although `render::render_memo` (`render.rs:381`) exists.
- **Reference:** `9F games/xs.c:586-621`: mouse x moves the piece, B1 rotates left, B2 drops, B3 rotates right. `622-646`: a/j left, f/; right, s/k rotate left, d/l rotate right, space drops. `727-750`: z/p/Esc pause, q/Del/^D quit. `9F sokoban/sokoban.c:253-302` (B1 route, B2 level menu, B3 menu) and `340` (Kup 0xF00E, Kdown 0xF800, Kleft 0xF011, Kright 0xF012). `sudoku.c:358,370`, `mahjongg.c:172` and `memo.c:134` all use `emenuhit`.
- **Impact:** 4s/5s players lose the game on a B3 rotate. Sudoku, mahjongg and memo cannot be played. Arrow keys do nothing.
- **Fix scope:** userspace. Drop the global B3 exit and route B3 to a per-game menu (r9-draw has no menuhit, so a small menu helper is needed). Adopt the xs.c key map, add the arrow runes, and wire input for sudoku, mahjongg and memo.
- **Test:** host: feed scripted MouseEvent/rune streams through the `on_event` closures and assert the state changes (B3 in 4s rotates and does not quit, 0xF011 moves left in sokoban, a B1 click fills a sudoku cell).

### D9. life pattern files; catclock time; text games (ISSUE / low)
- **life:** `tools.rs:246-262` parses only RLE (`x =`). Any other text is silently replaced by a built-in pattern, and there is no `/sys/games/lib/life/<name>` fallback. 9F: `life.c:302-334` parses `.`/`x` rows and the fallback path. The 9F flags `-3 -b -d -o -r` are not supported. **Test:** `life 2.eaters` (9F lib file) stamps the same cells.
- **catclock (low):** `tools.rs:394-417` starts at `-h/-m` (default 12:00) and advances one minute every four 250 ms ticks. 9F `catclock.c:223` uses `localtime(time(0))`. Fix: use SystemTime, the way guitools clock does (`guitools/src/tools.rs:263`).
- **blabs:** `tools.rs:496-509` is a Markov generator. 9F `blabs/blabs.c:735-830` is a libdraw bouncing-faces animation. It is the wrong program: rename the Markov tool and port the animation.
- **ana:** `tools.rs:468-477` takes the word from argv and the dictionary from argv[2] or stdin. 9F `ana.c:8,164,418-449` reads /sys/games/lib/anawords, reads words from stdin interactively, and takes argv[1] as the fixed count. `echo word | ana` hangs or errors on r9.
- **festoon (low):** `textfun.rs:174-196` is plain text with "12 December 2026" hard-coded (`184`). 9F `festoon.c:1455-1500` emits `.TL/.AU/.AS/.MT` for `troff -mm`, with flags `-p -t -e -z -sN` and numeric args.

### D10. mk: shell and environment semantics (ISSUE, rank 5)
- **r9:** `devtools/src/build/mk.rs:1094-1106` passes `-e` only when /bin/rc is **absent**, so on r9 it runs `rc -c recipe` with no `-e` and no `-I`. `mk.rs:769-781` exports every variable as one space-joined string. `mk.rs:478-518` textually expands `$var`/`${var}` in the recipe before rc sees it, including inside rc single quotes. No backquote `` `{cmd} `` support in assignments (`expand_words` 366+ handles only quotes). `nproc` is fixed at 1 and `main` always builds serially (`1217+`).
- **Reference:** `H cmd/mk/run.c:84` (`flags = "-e"` unless :E:) and `rc.c:4` (`shflags = "-I"`). `plan9.c:159-200`: the recipe is fed on stdin to `rc -I -e`, and `exportenv` writes lists NUL-separated, so `$prereq` is an rc list. Recipes are expanded by rc, not by mk. H mkfiles rely on backquote (`H cmd/mkfile:3,15,16`).
- **Impact:** failing steps in multi-line recipes are ignored, and the build "succeeds". `for(i in $prereq)` iterates once, and `$#prereq` is 1. Quoted `'$x'` gets mk's value. Every H mkfile that uses `` `{...} `` mis-parses.
- **Fix scope:** userspace. Always pass `-e` (except :E:) and `-I` to rc, export lists the rc way (r9 /env list encoding), stop pre-expanding recipes, and add backquote evaluation via rc.
- **Test:** host+r9 mk tests: a recipe `false; touch t` must fail and not create t. `for(i in $prereq) echo $i` prints N lines. `X=`{echo a b}` gives `$X` two words.

### D11. yacc / lex (ISSUE, rank 10)
- **yacc:** `devtools/src/build/yacc.rs:1128` has the skeleton `yyval = yylen ? ... : 0;`, which does not compile with `%union` YYSTYPE. A syntax error returns at once: the `error` token is never used for recovery and there is no yyerrflag. `1077` includes `<stdio.h>`/`<stdlib.h>`, not `<u.h>`/`<libc.h>`. `1236-1257`: `-D n`, `-s stem` and `-S` give "unknown option", and y.tab.h, y.output and y.tab.rs are always written. Reference: `H cmd/yacc.c:16-17` (/sys/lib/yaccpar) and `1190-1210`.
- **lex:** `devtools/src/build/lexgen.rs:903` accepts and ignores `-t`, so `lex -t x.l >x.c` produces an empty x.c and writes lex.yy.c instead. `-9` (Plan 9 headers) gives "unknown option" (`904-907`). An extra `lex.yy.rs` is always written (`940-951`). Reference: `H cmd/lex/lmain.c:98-119`.
- **Impact:** H grammars (rc syn.y, hoc.y and other %union/error users) do not round-trip, and H mkfile lex rules break.
- **Fix scope:** userspace. Honour `-t` and `-9`, accept `-D`/`-s`/`-S`, write `.rs` only on request, handle the union default (`yyval = yyvsp[sp+1]` or a memset), add error-token recovery, and emit Plan 9 headers by default.
- **Test:** host: yacc on a `%union` grammar with an empty rule compiles (cc -fsyntax-only). `lex -t` stdout is non-empty and no lex.yy.c is created.

### D12. tar (ISSUE, rank 7)
- **r9:** `archivetools/src/lib.rs:310-321`: on target_os="r9" (not `unix`) every file is recorded as 0644 and every dir as 0755. `set_mode` (`470-478`) is a no-op on r9. `199-246` rejects the H keys `T m R r u g P s i`. `safe_path` (`409-420`) turns a leading `/` into a fatal "refusing unsafe path" for the whole extract.
- **Reference:** `H cmd/tar.c:1275-1335` (key letters), `136` (`relative = 1`, strip the leading `/`), and the mode taken from dirstat on create and applied on extract.
- **Impact:** a tar round trip on r9 strips the execute bits from /bin and rc scripts. `tar xT` and `tar xR` scripts fail. Archives with absolute names cannot be extracted at all.
- **Fix scope:** userspace. Read and set the mode through r9's stat/wstat (there is no std unix ext), add the missing keys, and strip the leading `/` rather than refusing it.
- **Test:** r9: `tar c x | tar t v` shows 0755 on an executable, and after extract `ls -l` shows the bit. Host: an archive with `/abs/f` extracts to `abs/f`.

### D13. fstools file servers: 9P over stdio (ISSUE, rank 2)
- **Class:** the acme class.
- **r9:** `fstools/src/cli.rs:145-163` (partfs), `420-446` (9660srv/cdfs, dossrv, ext2srv, srvfs), `448-466` (pipefile `-i`), `475-480` (archfs), `525-560` (wikifs). All go through `serve()` (`cli.rs:596-620`) on stdin/stdout. Images are slurped with `read_file` and served read-only, and writes never reach the backing device.
- **Reference:** H dossrv and 9660srv post `/srv/dos` and `/srv/9660` and are mounted with `mount /srv/dos /n/x /dev/sdC0/dos`. srvfs posts `/srv/<name>`. partfs mounts partitions at /dev. archfs mounts on /mnt/arch. pipefile binds a pipe over a file.
- **Impact:** none of these can be mounted the Plan 9 way. Like acme before its fix, they only work under a host test harness.
- **Fix scope:** userspace. Reuse the ramfs pattern (`ramfs/src/main.rs:169-181`) as a shared helper in r9-9p (pipe, `post_service`, mount, `-i` for stdio, `-s` srvname, `-m` mntpt), then apply it to each server.
- **Test:** r9: `dossrv; mount -c /srv/dos /n/d img; ls /n/d` (and the same for 9660srv/srvfs). Host: the existing Tversion tests keep using `-i`.

### D14. discover: status written into /srv (ISSUE, rank 9)
- **r9:** `discover/src/main.rs:301-306` runs `fs::write("/srv/<name>.status", text)` and `318` removes it. The kernel `port/src/devsrv.rs:264-276` accepts only a decimal fd ("devsrv: not an fd number"), which is donor-faithful.
- **Impact:** every Status action logs an error, and the health projection never appears. A failed create may also leave an empty unposted srv entry.
- **Fix scope:** userspace. Project status into a file tree that discover serves or owns (e.g. under `/n/dom`, as the Project action does), not into devsrv.
- **Test:** r9 discovery gate: after a peer comes up, `cat <status path>` shows `healthy`.

### Cross-cutting: pixel byte order (audit §3, rank 3 there)
The live GUI paths send kernel-order R,G,B,A straight to the window image (`games/src/tools.rs:127`, `guitools/src/tools.rs:543`), which is correct only for r9's current K. The library helpers `games/src/render.rs:39` (`paint`, RGBA32 + `wire_bgra`) and `guitools/src/canvas.rs:135` send B,G,R,A, and only tests call them (`games/tests/render.rs:79`), so the tests lock in the T-order. No binary is affected today. When the coordinated chan/byte-order kernel step lands, switch all of these to `load_pixels_channel` with the screen's real chan, so the encoder rather than the app chooses the order.

### Minor (not ranked)
- nm: `-s` is "print archive symdef" in r9 (`devtools/src/obj/nm.rs:27,55-61`) but "don't sort" in H (`nm.c:61,269`). `-h` is ignored, so the file prefix is still printed (`nm.rs:28,150`). ELF64 symbols map to T, D, B and U correctly.
- cpp: `-M` (dependency output) is accepted and ignored. `-+` is rejected because the match is on `"+"` (`devtools/src/build/cpp.rs:551`).
- tar: operand selection is a bare prefix match (`archivetools/src/lib.rs:297`), so `a` also selects `ab/...`.
