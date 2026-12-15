# Glaringly False Comments Found in Tier 1C Audit (`ds/`, `crypto/`, `port/` VM/Floor)

Recorded during Wave 2 (`W2-T1C`) without broad Stage 2 comment churn, for Wave 4 cleanup:

1. **`ds/src/setops_simd.rs` (lines 157-158, 280-281)**
   - **Comment**:
     - Line 157 (x86_64 AVX2 `bitmap_and_simd`): `"clobber_abi names the vector and caller-saved GPR clobbers."`
     - Line 280 (aarch64 NEON `bitmap_and_simd`): `"clobber_abi names v0-v7 (all we use) and the caller-saved GPRs."`
   - **Actual Code**: Neither `asm!` block uses `clobber_abi`. Instead, x86_64 explicitly declares `out("ymm0") _, out("ymm1") _` alongside `inout(reg)` GPRs, and aarch64 explicitly declares `out("v0") _, out("v1") _, out("v2") _, out("v3") _` alongside `inout(reg)` / `out(reg)` GPRs (which is sound because no other registers are touched and `preserves_flags` is omitted).

2. **`crypto/src/mac.rs` (line 77) & `crypto/src/session.rs` (lines 130-131)**
   - **Comment**:
     - `crypto/src/mac.rs:77`: `"so the 8-byte capability tag verifies here."`
     - `crypto/src/session.rs:130-131`: `"The 8-byte StatelessCap tag over the capability's first 16 bytes under the table's domain secret (P8, D-14)."`
   - **Actual Code**: `CAP_BODY_LEN = 20` and `CAP_TAG_LEN = 16` (`crypto/src/session.rs:120-123`). `cap_tag` computes a **16-byte** (128-bit) truncated keyed-BLAKE3 tag over `"r9 stateless cap"` + the **20-byte** capability body.

3. **`port/src/mcslock.rs` (lines 175-178)**
   - **Comment**:
     - `OnceStatic::get` SAFETY comment: `"p was published from a &'static T (publish above) and is never replaced (publish panics on a second call)"`
   - **Actual Code**: Immediately above `get` (`lines 164-167`), `OnceStatic::republish(&self, val: &'static T)` explicitly replaces `self.ptr` with `Ordering::Release`. (Soundness still holds because every `republish` caller passes a `&'static T` that is never dropped, not because `self.ptr` is never replaced.)

4. **`port/src/swap.rs` (lines 19-21)**
   - **Comment**:
     - Module doc: `"Every compress/decompress path runs outside the arena lock; the per-CPU scratch pool is taken by try-lock in order so a preempted compressor's buffer is never waited on."`
   - **Actual Code**: `Lz4ZramPool::checkout_scratch` (`port/src/swap.rs:429-436`) is not a per-CPU `try_lock` array; it acquires a single `IrqSpinLock<Vec<Box<Lz4CoreScratch>>>` stack (`self.scratch_pool.lock(&node)`), popping a `Box<Lz4CoreScratch>` if available or allocating a fallback heap `Box` if empty.

5. **`port/src/superpage.rs` (lines 3-4)**
   - **Comment**:
     - Module doc: `"One 2 MiB superpage is eight 4 KiB sub-pages and each u64 covers 64 sub-pages, so [AtomicU64; 8] holds 512 residency bits in exactly one 64-byte cache line."`
   - **Actual Code**: One 2 MiB superpage is **512** 4 KiB sub-pages (`pub const SUBPAGES: usize = 512;`), represented by **eight `u64` words** of 64 bits each (`8 * 64 = 512`).
