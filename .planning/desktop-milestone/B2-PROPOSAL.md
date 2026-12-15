# B2 owner-review proposal — compositor-managed named-image presentation

Status: INTERFACE APPROVED by owner 2026-12-15 with all recommendations; implemented diff still needs owner review before integration (separate from B1). No kernel file edited. Zero new syscalls.

## Verified current state (port/src/devdraw.rs)
- `mirror_named_pixels` (1326–1366) copies child writes into owner's named image AND owner image 0 (1363), untranslated, no owner damage. Runs after `y`/`Y` (1322/1391) and software `d` (1540); skipped by the host-blit path (1426–1456).
- Child `v` (1208–1236) flush target = owner of child's first link (1228–1233) → child presents the **owner's whole framebuffer** with child dirty bounds; scanout outside DRAW lock (2209–2211); single shared `pending_flush` (576).
- `N` unpublish (1165–1171) does **not** cut child links (children keep mirroring).
- One `DRAW` lock; no owner wake path. ctl verbs: bind-gpu/unbind-gpu/label/top/resize; ctl must be OREAD/ORDWR.
- No tests cover image-0 mirroring or child-`v` owner presentation.
- rio `present_full` (desktop.rs 1213–1244) draws all GUI images over shells/menus; cursor restore repeats it. r9-draw has no root client id / ctl writer.
- Why userspace alone can't fix Z-order: kernel writes child pixels into rio's image 0 and scans out on child `v`.

## Design corrections found
1. Host-blit writes skip mirroring → must add damage there too.
2. Unpublish doesn't cut links.
3. §7 "damage wakes owner" vs §4 "poll": recommend **poll** (no wait queue).
4. ctl must be opened ORDWR for the verb.
5. r9-draw needs `client_id()` / ctl writer / damage reader (userspace diff).

## Proposal
- ctl verb `composite on` → `DrawClient.composite = true` (idempotent, no `off`, client lifetime).
- When on: mirror into owner named image id≠0 **only** (skip image 0), add area to owner damage; host-blit adds damage only; on child `v` whose flush target is a composite owner ≠ caller, `pending_flush = None` (child dirty rects still go to its `refresh`). Published image 0 keeps legacy behaviour.
- `#i/<id>/damage`: 0444, OREAD only, holds a client ref. 16-byte records (LE i32 min.x,min.y,max.x,max.y, owner coords). First read of a drain snapshots pending damage; reads use internal cursor ignoring offset (partial reads preserved); 0 bytes when clean; damage during drain → next snapshot. Coalesce intersecting/touching rects; max 32; overflow → one screen-rect record. Owner paints never generate damage.
- Per-client: `composite`, `damage: Vec<Rect>≤32`, `damage_overflow`, `damage_snap`, `damage_pos`.

## Files
port/src/devdraw.rs ≈ +150 code, ≈ +220 in-file `composite_tests`. Userspace (separate diffs): r9-draw display.rs ≈ +45, wire.rs ≈ +25; rio desktop.rs ≈ +70.

## Locking & wakeups
No new lock/wait queue; all under `DRAW`; scanout unchanged. rio polls `damage` ≤ once per frame (~16 ms) only while a GUI window is active.

## Cleanup
`f` on owner image drops damage when no published image remains; unpublish with composite on cuts child links (shared `f` path); child reattach adds new link, old cut on free; owner close clears state (children fall back to legacy self-presentation).

## Compatibility & fallback
Probe before first `publish_named`: open `/dev/draw/<cid>/damage` (old kernel: no such file), then `ctl` ORDWR write `composite on\n` (old: unknown verb). Any failure → legacy mirroring + one "degraded GUI effects" diagnostic. Old clients unaffected.

## Tests
Characterize legacy; composite: backing changes, image 0 unchanged, child `v` presents nothing, damage = drawn area for d/y/Y/host-blit (fake HostBlit); owner paints no damage; coalescing, 33-rect overflow, split reads 1+15/7+9, offset ignored, empty read 0, mid-drain → next snapshot; f/unpublish/owner close/child close/reattach; client alive with only damage open; image 0 legacy; OWRITE rejections; stat. ABI vectors: `636f6d706f73697465206f6e0a`; rect(10,20,30,40) → `0a000000 14000000 1e000000 28000000`.

## Serialization with B1
Both touch node consts, walk/open/read/stat. Land B1 first; reserve NODE_MOUSEX=0x08, NODE_DAMAGE=0x09; rebase B2.

## Owner decisions
- E1: Approve B2 interface + file list?
- E2: Cut child links on unpublish for **all** clients (bug fix) or only when composite on? Recommend all.
- E3: Poll model (no kernel wake) — recommend yes.
- Known non-goals: GPU-bound named images sharing a host resource (mixed Z-order through host not addressed; `#G` remains capability-gated); pre-existing shared `pending_flush` race; pre-existing `refresh` offset bug (fix separately?).
