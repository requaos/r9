# Dead Code & Retire Hitlist for W3_B (119 hits)

| File:Line | Match | Snippet |
|---|---|---|
| `ds/src/tpht/growing.rs:57` | `Retired` | `//! the pointer on as a [`Retired`], which claims the box back only in its` |
| `ds/src/tpht/growing.rs:79` | `Retired` | `//!   empties it returns a [`Retired`], for the consumer to drop once no` |
| `ds/src/tpht/growing.rs:304` | `Retired` | `pub unused: Option<Retired<WORDS, S>>,` |
| `ds/src/tpht/growing.rs:306` | `Retired` | `pub replaced: Option<Retired<WORDS, S>>,` |
| `ds/src/tpht/growing.rs:314` | `Retired` | `pub struct Retired<const WORDS: usize, S: TphtStore<WORDS>> {` |
| `ds/src/tpht/growing.rs:320` | `Retired` | `impl<const WORDS: usize, S: TphtStore<WORDS>> Retired<WORDS, S> {` |
| `ds/src/tpht/growing.rs:321` | `retired` | `/// A table never published, retired as it is: no reader can be in it.` |
| `ds/src/tpht/growing.rs:333` | `retired` | `/// The home blocks of the retired table.` |
| `ds/src/tpht/growing.rs:339` | `Retired` | `impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for Retired<WORDS, S> {` |
| `ds/src/tpht/growing.rs:340` | `retired` | `/// The one release of the table's box.  Whoever drops a retired table` |
| `ds/src/tpht/growing.rs:381` | `retired` | `/// that box until a retired table drops it.  Only from a step, like` |
| `ds/src/tpht/growing.rs:409` | `Retired` | `drop(self.take().map(\|pointer\| Retired::published(pointer, blocks)));` |
| `ds/src/tpht/growing.rs:776` | `Retired` | `pub fn install_first(&self, first: Table<WORDS, S>) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:782` | `Retired` | `Some(Retired::fresh(first))` |
| `ds/src/tpht/growing.rs:818` | `Retired` | `handback.unused = Some(Retired::fresh(next));` |
| `ds/src/tpht/growing.rs:820` | `Retired` | `None => handback.unused = Some(Retired::fresh(next)),` |
| `ds/src/tpht/growing.rs:829` | `Retired` | `pub fn move_to(&self, block: usize) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:836` | `Retired` | `pub fn step(&self) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:845` | `Retired` | `pub fn finish(&self) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:875` | `Retired` | `drop(current.map(\|pointer\| Retired::published(pointer, blocks)));` |
| `ds/src/tpht/growing.rs:877` | `Retired` | `drop(old.map(\|pointer\| Retired::published(pointer, blocks)));` |
| `ds/src/tpht/growing.rs:970` | `Retired` | `fn move_up_to(&self, up_to: usize) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:994` | `Retired` | `fn move_one(&self) -> Option<Retired<WORDS, S>> {` |
| `ds/src/tpht/growing.rs:1029` | `Retired` | `self.old.take().map(\|pointer\| Retired::published(pointer, old_blocks))` |
| `ds/src/tpht/growing.rs:1039` | `Retired` | `drop(current.map(\|pointer\| Retired::published(pointer, blocks)));` |
| `ds/src/tpht/growing.rs:1041` | `Retired` | `drop(old.map(\|pointer\| Retired::published(pointer, blocks)));` |
| `ds/src/tpht/growing.rs:2023` | `retired` | `/// every CPU is done: a retired table is not `Send`, and never needs` |
| `ds/src/tpht/growing.rs:2026` | `Retired` | `type Handed = Vec<Retired<2, BoxedStore<2>>>;` |
| `port/tests/aead_tlv.rs:142` | `#[allow(dead_code)]` | `#[allow(dead_code)] // used by the Task 2 rejection tests added in the next RED step` |
| `port/tests/aead_tlv.rs:491` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/tests/devgpu_test.rs:360` | `retired` | `assert_eq!(&buf[..n as usize], b"0 1\n", "not retired yet");` |
| `port/tests/rfork_test.rs:9` | `retired` | `//! `RFRANDMEM`) were retired with software cryptographic memory by the` |
| `port/tests/rfork_test.rs:30` | `harvey` | `let harvey: [(&str, u64); 12] = [` |
| `port/tests/rfork_test.rs:44` | `harvey` | `assert_eq!(&ALL[..FIRST_R9_ONLY], &harvey[..]);` |
| `port/tests/devmnt_test.rs:1272` | `retired` | `/// ref only — the value-copy era's double-Tclunk divergence retired):` |
| `port/tests/devmnt_test.rs:1320` | `retired` | `/// intermediates' leak retired — swept on the SUCCESS exit).` |
| `port/src/pagecache.rs:115` | `Retired` | `use ds::tpht::growing::{Growth, GrowingTpht, Insert, Retired, Table};` |
| `port/src/pagecache.rs:376` | `Retired` | `fn under<T>(&self, f: impl FnOnce(&mut CacheState<F>, &mut Vec<Retired<WORDS, FrameStore<F>>>) -> T) -> T {` |
| `port/src/pagecache.rs:1026` | `Retired` | `freed: &mut Vec<Retired<WORDS, FrameStore<F>>>,` |
| `port/src/swapindex.rs:18` | `retired` | `//!   retired outside the lock).  Differs from the prose plans' fixed` |
| `port/src/swapindex.rs:32` | `Retired` | `use ds::tpht::growing::{Growth, GrowingTpht, Placed as PlacedInTable, Retired};` |
| `port/src/swapindex.rs:349` | `retired` | `///   table allocation and retired-table drop runs outside `step_lock`.` |
| `port/src/swapindex.rs:502` | `retired` | `let retired = {` |
| `port/src/swapindex.rs:507` | `retired` | `self.release(retired);` |
| `port/src/swapindex.rs:511` | `retired` | `let retired = {` |
| `port/src/swapindex.rs:516` | `retired` | `self.release(retired);` |
| `port/src/swapindex.rs:539` | `retired` | `let retired = {` |
| `port/src/swapindex.rs:544` | `retired` | `self.release(retired);` |
| `port/src/swapindex.rs:547` | `retired` | `/// Wait for all in-flight lock-free readers to leave, then drop a retired` |
| `port/src/swapindex.rs:549` | `retired` | `fn release(&self, retired: Option<Retired<WORDS, FrameStore<F>>>) {` |
| `port/src/swapindex.rs:550` | `retired` | `let Some(retired) = retired else { return };` |
| `port/src/swapindex.rs:555` | `retired` | `drop(retired);` |
| `port/src/devsd_tests.rs:67` | `retired` | `/// Completions the mock device has retired.` |
| `port/src/chan.rs:80` | `shim` | `/// The optional 40-byte mesh overlay routing shim (RFC §4.1).` |
| `port/src/devssl_tests.rs:231` | `harvey` | `let pt = b"harvey devssl loopback record";` |
| `port/src/rfork.rs:7` | `retired` | `//! held bits 18-20 (`RFCKEY`, `RFROBASE`, `RFRANDMEM`) were retired` |
| `port/src/devsd.rs:432` | `retired` | `/// A request posted and not yet retired.  A late or duplicate` |
| `port/src/devproc.rs:651` | `RETIRED` | `// "noswap" (donor CMnoswap): RETIRED upstream — a no-op` |
| `port/src/dat.rs:83` | `retired` | `/// flags.  These replace the retired `Mode` bitflags skeleton, whose` |
| `port/src/dat.rs:206` | `retired` | `/// (Arc::strong_count == 1) — the double-Tclunk divergence retired.` |
| `port/src/dat.rs:468` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/dat.rs:496` | `TODO` | `// TODO(cross): block linkage.` |
| `port/src/lib.rs:12` | `shim` | `// `globalalloc` (the GlobalAlloc shim: the trait's unsafe fn surface, the` |
| `port/src/devgpu.rs:800` | `retired` | `/// Whether a submitted fence has retired.` |
| `port/src/smp.rs:1050` | `bring-up` | `// A cpu id outside the table is an arch bring-up bug; skipping the` |
| `port/src/mesh_route.rs:6` | `shim` | `//! cleartext route shim; the sealed payload is opened with the session's` |
| `port/src/mesh_route.rs:72` | `shim` | `/// Open one inbound datagram: parse/validate the route shim, then run` |
| `port/src/mesh_route.rs:105` | `shim` | `/// Seal one outgoing message and prepend the route shim with the` |
| `port/src/netif.rs:376` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/netif.rs:906` | `retired` | `/// when its TX drain retired ≥1 entry.` |
| `port/src/globalalloc.rs:1` | `shim` | `//! The allocator's GlobalAlloc shim — the named` |
| `port/src/swap_blk.rs:654` | `bring-up` | `/// An in-memory `SwapBlockDev` for host tests and bring-up.  Blocks are` |
| `port/src/virtio_tests.rs:623` | `retired` | `// retired slot 0 is postable again when the position comes back around` |
| `port/src/virtio_tests.rs:631` | `retired` | `"the retired slot is postable again (no RingFull on a recovered slot)"` |
| `port/src/virtio_tests.rs:678` | `retired` | `panic!("a used-ring id for an unposted slot must be rejected, not retired twice");` |
| `port/src/devcons.rs:7` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devcons.rs:9` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devcons.rs:11` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devcons.rs:13` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devcons.rs:15` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/allocator.rs:24` | `shim` | `/// GlobalAlloc shim module (`globalalloc.rs`) so this module is` |
| `port/src/allocator.rs:63` | `shim` | `/// The NonNull view (crate-internal — the shim's slice construction).` |
| `port/src/allocator.rs:734` | `shim` | `/// The GlobalAlloc shim's re-export (the shim's unsafe lives` |
| `port/src/virtio.rs:459` | `retired` | `/// A retired used-ring buffer: the owning slot plus the device-written` |
| `port/src/virtio.rs:500` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/virtio.rs:3346` | `retired` | `/// One retired PCM transfer.` |
| `port/src/devip_tests.rs:25` | `SHIM` | `//!   phase's FIRST pin: the verdict (PASS-path vs SHIM-path) is recorded in` |
| `port/src/palloc.rs:2233` | `retired` | `let retired = Arc::new(Mutex::new(Vec::<PhysAddr>::new()));` |
| `port/src/palloc.rs:2257` | `retired` | `// retired frames.` |
| `port/src/palloc.rs:2260` | `retired` | `let ev_retired = Arc::clone(&retired);` |
| `port/src/palloc.rs:2281` | `retired` | `let mut retired = ev_retired.lock().unwrap();` |
| `port/src/palloc.rs:2282` | `retired` | `if let Some(pa) = retired.pop() {` |
| `port/src/palloc.rs:2283` | `retired` | `drop(retired);` |
| `port/src/palloc.rs:2284` | `retired` | `ev_alloc.free_frame(pa).expect("retired frames are unpinned and active");` |
| `port/src/fdt.rs:687` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devcap.rs:88` | `#[allow(dead_code)]` | `#[allow(dead_code)] // the donor's dead field, ported on purpose` |
| `port/src/devmnt.rs:987` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/mem.rs:145` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/chan/transport.rs:164` | `retired` | `/// The callback receives the generation being retired and that generation's` |
| `port/src/chan/transport.rs:691` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/chan/transport.rs:1567` | `retired` | `/// `drain` runs with the generation being retired and that generation's` |
| `port/src/chan/wire.rs:480` | `shim` | `/// The optional 40-byte mesh overlay routing shim (RFC §4.1).` |
| `port/src/devip/proto.rs:1864` | `#[allow(dead_code)]` | `#[allow(dead_code)] // exercised by the host pin today; the icmp-ingress caller is §12.7's recorded corner` |
| `port/src/devip/proto.rs:2349` | `#[allow(dead_code)]` | `#[allow(dead_code)] // EstabResets is zero-mapped this era (see TCP_STATS)` |
| `port/src/devip/proto.rs:2354` | `#[allow(dead_code)]` | `#[allow(dead_code)] // the retransmit/reseq/recovery block: smoltcp-internal, zero-mapped` |
| `port/src/devip/proto.rs:2416` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/phyadapt.rs:422` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/ipifc.rs:68` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:50` | `#[allow(dead_code)]` | `#[allow(dead_code)] // the fs flag is vocabulary-complete; nothing logs under it this era` |
| `port/src/devip/netlog.rs:54` | `#[allow(dead_code)]` | `#[allow(dead_code)] // compress/gre/esp/ppp: the donor's vocabulary, unwired protos this era` |
| `port/src/devip/netlog.rs:56` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:58` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:60` | `#[allow(dead_code)]` | `#[allow(dead_code)] // tcpwin/tcprxmt are packet-window/rxmt traces — the smoltcp era never emits them` |
| `port/src/devip/netlog.rs:62` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:64` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:66` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:68` | `#[allow(dead_code)]` | `#[allow(dead_code)]` |
| `port/src/devip/netlog.rs:273` | `#[allow(dead_code)]` | `#[allow(dead_code)] // read by the Task-2 pins' assert surface` |
| `port/src/devip/netlog.rs:280` | `#[allow(dead_code)]` | `#[allow(dead_code)] // the Task-2 netlog pin` |
