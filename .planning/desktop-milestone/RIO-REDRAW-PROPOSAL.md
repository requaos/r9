# RIO-REDRAW: rio uncovered-region redraw bug, findings and kernel proposal

Status: the remaining cause is in the kernel (port/src/devdraw.rs). It NEEDS OWNER APPROVAL.
Diff: `.planning/desktop-milestone/RIO-REDRAW-kernel.diff`. It applies with `git apply` on
`fix/rio-redraw` (integ/h20-wave1 + fix/h22-h14-live) and includes the tests that reproduce
the bug. Nothing under port/src is committed. No QEMU run was made. The evidence was only read.

## Per symptom

| symptom | evidence | cause | status |
|---|---|---|---|
| 1. no window pixels below row 255 after a focus change with 3 windows; the named client "does not repaint"; rc paste lands in the undrawn area | iter3 14/15/20/21 (rev 9605b829): the cut is at exactly y=255 at every x | Old wire bug. devdraw read r9-draw's alloc clipr at the wrong offset, so `clipr.max.y` aliased the colour word. BLACK 0x000000FF gave 255, and the retained frame clipped every `d` (layer blends, GUI images) to rows 0..254. `y` loads ignore the clip, which is why the wallpaper still reached the screen. | Already fixed on this base: 560204ba (explicit clip), 973e334b/05bed72c (Plan 9 `b` layout), 13c7a393 (workaround dropped). iter5/iter6 (current kernel) do not show the cut. Regression tests are listed below. |
| 2. raising acme leaves the shell's uncovered strip "mostly unpainted" | iter5 1920 08-acme-final.png | Not a redraw bug. Diffing 07 against 08 over the strip x 1218..1442, y 108..760 and the bottom band leaves only the focus border colour (85,170,170)→(158,238,238) and 40 cursor pixels. The strip is the shell's white classic body. Its lines end before x=1216, except the "64" of e048, which is drawn. acme's own white window is H22 R2 (mousex), fixed on fix/h22-h14-live. | No change needed. |
| 3. after acme exits, the background and the startup shell are black. Same family: black patches inside acme's window in iter6 15/20 | iter6-acme 18-acme-exited.png and later; iter6 1024 15/20-*.png | **Kernel.** See below. rio's own frame is correct: rio's fb holds the full scene. The hardware scanout was overwritten by acme's private, never-drawn framebuffer. | RIO-REDRAW-kernel.diff |

## Symptom 3 root cause (port/src/devdraw.rs)

Every devdraw client has its own screen-sized framebuffer. It starts black
(`DrawClient::new`, `Framebuffer2D::new(.., 0x0000_00FF)`). All clients scan out into the one
virtio-gpu resource (`scanout_flush_rect`, aarch64/src/platform/virt/pci.rs:2424).

1. `'v'` with nothing dirty scans out the whole framebuffer. devdraw.rs `b'v'` folds
   `client.dirty` into `bounds`. When there are none, `bounds` is `None`, and
   `scanout_flush_rect(fb, None)` copies all of (0,0,w,h). Harvey `drawflush` flushes
   `flushrect` only when it is non-empty.
2. Dirty rects are recorded for every image, including off-screen ones. `push_dirty` is called
   from `store_wire_pixels` and `draw_packet` for any `dst`. Harvey `dstflush` records only
   writes to the screen, or to a layer on it.
3. After its link is cut, a child presents its own framebuffer. On a resize, rio allocates and
   publishes a new `win.N` and frees the old image (`sync_live_windows`; Harvey rio does the
   same: the client must `getwindow` again). The `'f'` cuts the child's `named_links`
   (devdraw.rs `b'f'`). From then on `flush_owner` is the child itself, so its next `'v'`
   presents the child's black fb. The bounds are its rects drawn before the cut, or, with
   nothing drawn, the whole screen (1).

In iter6-acme, acme was on `#i/mousex` (H22 R2), so it never reattached after the resize. At
exit, `DisplayInner::drop` (r9-draw display.rs:228) queues frees plus a bare `'v'`. That bare
flush blanked the whole scanout black. rio saw `GuiChanged{active:false}` and repainted
exactly the acme window extent (its snapshot damage), which is what 18-acme-exited.png shows.
The same unlinked flushes, with acme's tag and column rects as bounds, left the black patches
inside acme's window in iter6 15/20. rio never repairs either: from its side nothing changed.

The H22 fixes (acme reattaches on `/dev/mouse`) shrink the window, but they do not close it. Any
GUI client exits right after rio frees its image (window delete, close, resize race), and a
client whose owner died, still blank the screen with its final flush.

## Kernel change (RIO-REDRAW-kernel.diff)

- `DrawClient.dirty` becomes `Vec<(image id, Rect)>`.
- New `DrawClient::flush_bounds(presents_itself)`. A client presenting itself scans out only
  rects written to its image 0. A linked child scans out only rects written to images still in
  `named_links` (mirrored into the owner, the legacy path). `None` when nothing visible changed.
- `'v'` presents nothing when `flush_bounds` is `None`, as well as when the flush is managed (B2).
- Tests (composite_tests):
  - New `a_child_whose_window_image_was_freed_never_scans_out_its_framebuffer`, legacy and
    composite: writes before the cut, writes after it, and an empty flush.
  - New `flush_scans_out_only_screen_rects`: an empty `v`, off-screen loads, then a screen draw
    presents exactly that rect.
  - `composite_unpublish_…`, `owner_close_lets_child_present_itself` and
    `composite_child_flush_presents_nothing_but_owner_flush_does` were updated. An orphaned
    image 5 is off screen; the child still presents its own image-0 writes; the owner draws
    before it flushes.
  - The 4 new or changed tests fail without the fix. `cargo test -p port` is all green with the
    diff applied, run in a scratch export. clippy shows no devdraw.rs warnings.

Side effect: rio's flushes now scan out only the rects it `show`s. Before, they also covered
its off-screen retained/layer uploads.

## rio side (committed on fix/rio-redraw)

rio's damage and expose bookkeeping (`SceneSnapshot::damage`, `Presenter::paint`) is correct
for every reported sequence. `tests/redraw.rs` checks that every visible pixel equals a full
redraw after each step. The scenarios run on SoftSurface at 1024x768 with classic, shadowed
and example-dark styles:

- 3 overlapping windows with focus clicked round them; the border is asserted at y=400 and y=522.
- A GUI window raised over a shell, then lowered, raised again and closed.
- acme-like GUI exit after a resize. The background and the startup strip are never black, and
  the window then closes.
- The same sequences through rio's real device packets (DeviceSurface + DrawTarget) replayed
  into the r9term libmemdraw oracle. The oracle screen equals the software screen everywhere,
  including below y=255.

## What the next desktop-evidence run should show (pixel checks to add)

With the kernel diff and fix/h22-h14-live in the image:

- iter6-acme `18-acme-exited.png`:
  - pixels outside the acme window equal `17-acme-resized.png` (the background, the startup
    strip x 737..766, y 78..536), apart from the pointer and focus-border colours;
  - zero (0,0,0) pixels outside the window rect, while the classic background is (119,119,119).
- Default run, `15-named-client.png` / `20-resized-over-named.png`: no (0,0,0) pixels inside
  acme's visible rect, where acme draws its body/tag colours.
- iter3-style check, any shot with windows: rows ≥255 inside each window's wctl rectangle hold
  its border colour on the left and right edges (e.g. x=minx, y=400). That is no wallpaper
  showing through the frame.
- A harness check `black_outside_windows=0`: count of (0,0,0) pixels outside every
  `/mnt/wsys/wsys/*/wctl` rectangle, for each shot after the classic config is active.
