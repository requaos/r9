# Wave 2 Tier-2C (`port` Storage, GPU, Draw, Audio, VM & VirtIO) — False / Stale Comments Log

Recorded for Wave 4 comment pass (no broad comment cleanup performed in Stage 2):

1. **`port/src/virtio.rs:941-943`**:
   - Comment claims: `/// virtio-blk — the transport's second consumer ...`
   - Reality: `virtio.rs` now hosts five consumers (`virtio-net`, `virtio-blk`, `virtio-gpu`, `virtio-input`, `virtio-console`, `virtio-sound` — six total!).
2. **`port/src/virtio.rs:2633`**:
   - Comment claims: `// virtio-sound — the transport's fifth consumer`
   - Reality: `virtio-sound` is the sixth VirtIO device consumer in `port/src/virtio.rs` (after net, blk, gpu, input, console).
3. **`port/src/virtio.rs:1048`**:
   - Comment claims: `/// One slot (qsize = 4 holds the 3-descriptor chain with room);`
   - Reality: `BlkQueue` supports multi-slot / discard / flush descriptor chains, and `qsize` is negotiated up to `MAX_QSIZE` (256), not hardcoded to `qsize = 4`.
4. **`port/src/devsd.rs:707`**:
   - Comment claims: `// Read or write raw sectors — only whole-sector I/O reaches here.`
   - Reality: `read_chunks` / `write_chunks` handle both full-sector and partial-sector bounce-buffered I/O (`!chunk.full`).
5. **`port/src/devvirtioport.rs:33-34` & `363`**:
   - Module doc claims `/dev/virtio-ports` has no `ref_open` hook notes while `Chan::dup` (`port/src/dat.rs:334-345`) bumps open counts for `#G`, `#i`, `#V` and omits `#P` (`DEV_VIRTIO_PORT`), even though `VirtioPortDevice::close` decrements `guest_opens` per closed `Chan`.
6. **`port/src/devdraw.rs:2-3`**:
   - Module header describes the `#i` tree as `/dev/draw/{new, <client>/{ctl,data,colormap,refresh}}` only, omitting the root `/dev/winname` file (`QID_WINNAME`) added for `rio` per-window GUI takeover.
7. **`port/src/devgpu.rs:2-3` & `1363`**:
   - Module header & `walk` doc list `<ctx>/{ctl,cmd,blob,fence}`, omitting `<ctx>/state.bin` (`NODE_STATE_BIN`) added for live GPU context migration.
8. **`port/src/devvm.rs:2` & `1301`**:
   - Doc comments list `<id>/{ctl,mem,regs,wait,irq}`, omitting `<id>/dirty` (`NODE_DIRTY`) and `<id>/snap` (`NODE_SNAP`) added in Phase M.7.
