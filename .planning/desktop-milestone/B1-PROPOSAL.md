# B1 owner-review proposal — modifier-aware mouse samples + wheel (`#i/mousex`)

Status: INTERFACE APPROVED by owner 2026-12-15 with all recommendations; implemented diff still needs owner review before integration. No kernel file has been edited. Zero new syscalls.

## Verified current state
- arm64 virtio-input has INTx disabled (pci.rs:2784); CPU0 1 kHz tick only *checks* pending (pci.rs:2901, timer.rs:170) and wakes console waiters.
- Keyboard drained only by `/dev/cons` reads (devcons.rs:1386 → pci.rs:2846); tablet drained only by `#i/mouse` reads (devdraw.rs:2047 → pci.rs:2875). No common pump; modifier state only advances when cons is read.
- Device role chosen by PCI slot order (0 kbd, 1 tablet; pci.rs:2835/2839), not EV_BITS.
- `EvdevKeymap` (virtio.rs:1923): 3 merged booleans; releasing one Shift clears both; no Meta.
- `TabletState::apply` (virtio.rs:2083): ABS + BTN only; REL/SYN ignored → no wheel.
- devdraw mouse ring: one global 256×49 B ring, drop-oldest; `msec` is a packet counter (:2018); `partial` is global (not per-fid); no open counting.
- x86_64 q35 has no virtio-input/PS2 → no producer change; mousex stays empty. riscv64 has no draw.
- Gate QEMU: `virtio-tablet-pci`; REL_WHEEL ±1 expected, HI_RES not expected — must be confirmed by trace.

## Proposal
1. **Single input pump** in `aarch64/.../pci.rs`: one IrqSpinLock (rank 92) over both virtqueues, keymap, tablet state, 1 KiB rune FIFO (drop-oldest + counter). Bounded rounds (64 events/queue), keyboard first then tablet; modifiers sampled at each tablet `SYN_REPORT`. Called from cons drain (which then only pops the FIFO) and the mouse poll hook; **optionally** from the CPU0 tick (timer.rs +3) for prompt sampling.
2. **Keymap:** 8-bit down mask, separate L/R for Ctrl 29/97, Alt 56/100, Shift 42/54, Meta 125/126; repeats ignored for state; reset clears. Runes unchanged except fixing the L/R release bug.
3. **Tablet:** SYN-framed; REL_WHEEL accumulator with residual carry, `i32::MIN` safe, HI_RES(11) 120/detent with coarse suppression. Each detent: held|8 (up) or held|16 (down), then held. Emitted on both rings.
4. **`#i/mousex`** (`/dev/draw/mousex` via existing bind): 54-byte record = 49-byte `m`/`r` with real wrapping ms + modifier byte (bit0 Ctrl, 1 Alt, 2 Shift, 3 Meta, 4 reset; rest zero) + LE u32 seq. Separate 256-entry ring, own partial state, single opener (second open → "in use"), open clears ring and queues a reset, overflow → reset + seq gap. Enabled only while open.

## Files (estimate)
virtio.rs +110/−15 · virtio_input_tests.rs +170 · aarch64 pci.rs +130/−55 · devdraw.rs +160 (+130 tests) · timer.rs +3 only if tick pump approved · devcons.rs/smp.rs/x86_64: 0. Optional EV_BITS role probe ≈ +40 in pci.rs.

## Locking & wakeups
`consin` → pump(92) → `devmouse`/`devmousex`(93, sequential, never nested). `input_keymap`/`input_tablet` locks removed. No allocation or blocking under the pump lock; draw-side resize work done before taking it. Readers keep the console wait list; `mouse_pending` also reports mousex.

## Compatibility & fallback
Legacy `#i/mouse` stays 49 B, same masks, counter-style msec; only addition is wheel pulses (8/16 as Plan 9 expects). No mousex reader → nothing queued. Old kernel → open fails → userspace `Mousectl` fallback without modifiers (already implemented in B0).

## Tests
Keymap L/R/Meta/repeat/reset; wheel ±1/±3/carry/i32::MIN/hi-res; SYN framing (button inside frame ordered, motion coalesced); pump keyboard-first ordering with fake queues (Ctrl-down, click, Ctrl-up); mousex single-opener, refcount, short reads, wrap/gap reset, `r` on both; fixed 54-byte ABI goldens; unchanged legacy traces; boot-r9-smoke re-run.

## Owner decisions
- D1: Approve B1 interface + file list above?
- D2: Tick-driven pump (timer.rs +3)? Without it, ordering across a fully-queued Ctrl press/click/release is lost while no reader is active — recommended YES.
- D3: Legacy `#i/mouse` msec stays a counter (recommended); real ms only on mousex.
- D4: Add EV_BITS role probe instead of slot order (recommended, +40 lines).
- Pre-sign-off: capture a raw QEMU tablet trace to confirm REL_WHEEL.
