//! Load Plan 9 a.out and ELF images. Install writable loads and the initial
//! heap eagerly, then map the Tos page and the stack seed below it. Read-only
//! image pages and deeper stack pages fault in on demand.
//!
//! `exec_into` seeds a new TrapFrame. `exec_replace` validates the new image
//! before releasing the old one and rewriting the live frame.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr;

use port::Result;
use port::attach::AttachedSeg;
use port::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange, VirtRange};
use port::paqfs::PaqDir;
use port::println;

use crate::kmem::physaddr_as_ptr_mut_offset_from_kzero;
use crate::pagealloc;
use crate::param::KZERO;
use crate::proc::{ByteBacking, ByteSource, MappingRecord, Proc, ProcState, SegKind, Segments};
use crate::trap::TrapFrame;
use crate::vm::{self, Entry, PageSize, PhysPageAllocator, RootPageTableType, VmTraitImpl};

// --- r9 user address-space policy (r9 owns stack-top placement,
// segment/growth policy, and the initial stack frame; text/data VAs are
// fixed by 7l in the a.out header) ---
/// Top of the user stack.
pub const USTACKTOP: usize = 0x0000_8000_0000_0000;
/// Stack-growth bound (the donor's USTKSIZE reference value).
pub const USTKSIZE: usize = 16 * 1024 * 1024;
/// Ceiling for text/data/bss VAs.
pub const USTOP: usize = USTACKTOP - USTKSIZE;

// Plan 9 a.out layout emitted by 7l.
/// R_MAGIC arm64: _MAGIC(HDR_MAGIC, 28).
const R_MAGIC_AARCH64: u32 = 0x8C47;
/// HDR_MAGIC header size: 8×BE u32 + the BE u64 entry at bytes 32..39;
/// text follows at file offset 40.
const HDR_SIZE: usize = 40;
/// 7l's default text VA (INITTEXT = 0x10000 + HEADR, no -T flag).
pub const INITTEXT: usize = 0x10000 + HDR_SIZE;
/// The text mapping base: 7l includes the 40-byte header in the text
/// mapping, so text pages map from 0x10000 and the fault handler's text
/// file offset is pageVA - 0x10000.
pub const TEXT_MAP_BASE: usize = 0x10000;
/// Size of the arm64 Tos structure, excluding the alignment gap above it.
const TOS_SIZE: usize = 88;
/// `cyclefreq` follows the 40-byte `prof` structure. On virt the kernel
/// publishes the generic counter rate for `Instant` to scale CNTVCT_EL0.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
const TOS_CYCLEFREQ: usize = 40;
/// Eager stack depth, including the top Tos page. The seed accommodates a
/// large argument block and early frames; the full growth limit is USTKSIZE.
const STACK_EAGER_PAGES: usize = 64;
/// Byte budget below Tos for argument strings, terminators and pointer slots.
/// `check_seed_fit` also accounts for frame alignment.
pub(crate) const EXEC_ARGS_BYTES: usize = (STACK_EAGER_PAGES - 1) * PAGE_SIZE_4K;
/// Most argv entries staged for one exec.
pub(crate) const MAX_EXEC_ARGS: usize = 4096;
/// Per-argument copy bound (the same bound `UserString::copy_from` enforces:
/// the string must close within this many bytes).  The byte budget above is
/// the binding total constraint.
pub(crate) const MAX_EXEC_ARG_LEN: usize = EXEC_ARGS_BYTES;
const _: () = assert!(MAX_EXEC_ARGS >= 1024);
const _: () = assert!(MAX_EXEC_ARG_LEN >= 4096);
const _: () = assert!(EXEC_ARGS_BYTES >= 64 * 1024 && EXEC_ARGS_BYTES <= 256 * 1024);

/// The lowest address the eager stack reaches: the floor of the initial frame.
const fn stack_floor() -> usize {
    USTACKTOP - STACK_EAGER_PAGES * PAGE_SIZE_4K
}

/// Arguments end at the foot of the private Tos page.
const fn seed_args_va() -> usize {
    USTACKTOP - PAGE_SIZE_4K
}

/// The #! (hash-bang) line bound — the donor's MIN(sizeof(Exec), hdrsz)
/// (sysproc.c:293): sizeof(Exec) is 32 on the 8-u32 Exec shape, so the
/// interpreter line INCLUDING its newline must close within 32 bytes of
/// the file head.  The x86_64 SHEBANG_LINE_BOUND.
const SHEBANG_LINE_BOUND: usize = 32;

/// The recursion cap: the donor allows exactly ONE #! hop implicitly
/// (the post-#! magic check rejects a script interpreter), made
/// explicit — a #! interpreter that is itself a #! script recurses
/// through the same path at most twice; a third expansion is a loud
/// reject.  The x86_64 MAX_SHEBANG_DEPTH.
const MAX_SHEBANG_DEPTH: usize = 2;

/// The #! pre-pass's result (the pure half of the donor algorithm of
/// record, sysproc.c:282-324).
#[derive(Debug, PartialEq)]
pub(crate) struct ShebangExec {
    /// progarg[0] BEFORE its substitution — the interpreter file to
    /// open in place of the script (resolved by normal namec, no extra
    /// path handling).
    pub interpreter: Vec<u8>,
    /// The FULL replacement argv, donor order verbatim:
    /// [elem, #!tokens[1..], file, caller.argv[1..]] — the donor
    /// replaces progarg[0] (the interpreter path) with `elem` (the
    /// script's final path element, sysproc.c:308-309 "replace $0 with
    /// the original path's name") and throws the caller's argv[0] away
    /// (sysproc.c:446-447, "argv[0] gets validated even though it will
    /// be thrown away if this is a shell script").
    pub argv: Vec<Vec<u8>>,
}

/// The #! sniff + argv construction — the pure, host-pinnable half of
/// the pre-pass (the x86_64 shebang_pass, ported unchanged).  `head`
/// carries the first `n` bytes read from the file (the donor's hdrsz —
/// NOT required to reach the 40-byte a.out header: a service script is
/// typically ~15 bytes); `file` is the path the caller exec'd (donor
/// `file`), `elem` its final element (donor `elem`, from the original
/// namec), `caller_args` the exec'd call's argv.  Returns Ok(None) for
/// a non-#! file (the plain a.out path proceeds byte-identically),
/// Ok(Some(..)) for a script, Err for the donor's Ebadexec-class
/// rejects.
pub(crate) fn shebang_pass(
    head: &[u8],
    n: usize,
    file: &[u8],
    elem: &[u8],
    caller_args: &[&[u8]],
) -> Result<Option<ShebangExec>> {
    // The donor's hdrsz < 2 gate (sysproc.c:288-289) is NOT ported as a
    // reject: a head shorter than the marker cannot BE a script, and
    // the plain path's own unchanged loud error (read_aout's short
    // read) owns that shape — the else-branch stays byte-identical
    // with today.
    if n < 2 || !(head[0] == b'#' && head[1] == b'!') {
        return Ok(None);
    }
    // memccpy to the newline within MIN(sizeof(Exec), hdrsz)
    // (sysproc.c:293): a line that does not close inside the bound is
    // the donor's Ebadexec.
    let bound = n.min(SHEBANG_LINE_BOUND).min(head.len());
    let Some(nl) = head[..bound].iter().position(|&b| b == b'\n') else {
        return Err("exec: bad header (hash-bang line unterminated)");
    };
    // tokenize(line+2) (sysproc.c:297): whitespace-separated tokens,
    // empty runs skipped; an empty token list is the donor's Ebadexec.
    let tokens: Vec<&[u8]> = head[2..nl]
        .split(|&b| b == b' ' || b == b'\t')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Err("exec: bad header (empty hash-bang line)");
    }
    // The donor argv assembly (sysproc.c:301-309): the script path is
    // appended after the #! tokens, then progarg[0] (the interpreter
    // path) is REPLACED by elem — the interpreter is opened as the new
    // image while argv[0] names the SCRIPT ("replace $0 with the
    // original path's name").
    let mut argv: Vec<Vec<u8>> = Vec::with_capacity(1 + tokens.len() + caller_args.len());
    argv.push(elem.to_vec());
    for t in &tokens[1..] {
        argv.push(t.to_vec());
    }
    argv.push(file.to_vec());
    // The caller's argv follows with argv[0] thrown away (sysproc.c:
    // 446-447): listen's blind execl of a service file becomes the
    // interpreter with -R, the trailing service/proto/dir args after
    // the script path.
    for a in caller_args.iter().skip(1) {
        argv.push(a.to_vec());
    }
    // The donor's tokenize silently drops tokens past nelem(progarg)=17;
    // the LOUD shape is pinned instead — never a silent truncation.  The
    // count cap is MAX_EXEC_ARGS and the byte fit lives in check_seed_fit,
    // the same limits in both halves of the exec path.
    if argv.len() > MAX_EXEC_ARGS {
        return Err("exec: too many args");
    }
    Ok(Some(ShebangExec { interpreter: tokens[0].to_vec(), argv }))
}

/// A validated a.out header (all on-disk fields big-endian).
#[derive(Debug)]
pub struct AoutHeader {
    pub text: u64,
    pub data: u64,
    pub bss: u64,
    pub syms: u64,
    pub entry: u64,
    /// Text VA (INITTEXT); the mapping base is TEXT_MAP_BASE (header
    /// included).
    pub text_va: usize,
    /// Data VA — the 64K-aligned VA above text (7l's R_MAGIC alignment).
    pub data_va: usize,
}

fn be32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

/// Parse and validate an a.out header (the donor sysexec check set,
/// ported — every violation is a loud Err before any mapping exists).
pub fn parse_aout(bytes: &[u8]) -> Result<AoutHeader> {
    if bytes.len() < HDR_SIZE {
        return Err("exec: short a.out header");
    }
    let magic = be32(bytes, 0).ok_or("exec: short a.out header")?;
    if magic != R_MAGIC_AARCH64 {
        return Err("exec: bad a.out magic (not R_MAGIC arm64)");
    }
    // Bounds proven above: the header is 40 bytes.
    let text = be32(bytes, 4).unwrap() as u64;
    let data = be32(bytes, 8).unwrap() as u64;
    let bss = be32(bytes, 12).unwrap() as u64;
    let syms = be32(bytes, 16).unwrap() as u64;
    // The u32 entry field at 24 is vestigial on HDR_MAGIC arches; the real
    // entry point is the BE u64 at bytes 32..39.
    let entry = be64(bytes, 32).ok_or("exec: short a.out header")?;

    if text == 0 {
        return Err("exec: empty text segment");
    }
    let text_va = INITTEXT;
    if entry < text_va as u64 || entry >= text_va as u64 + text {
        return Err("exec: entry point outside text segment");
    }
    // Data VA: the 64K-aligned VA above text (donor align=0xffff for
    // R_MAGIC).  File offset is 40+textsize — NOT page-aligned.
    let data_va = (text_va + text as usize).next_multiple_of(0x10000);
    if data_va as u64 + data + bss >= USTOP as u64 {
        return Err("exec: text+data+bss exceeds USTOP");
    }
    Ok(AoutHeader { text, data, bss, syms, entry, text_va, data_va })
}

/// Read + parse + validate the 40-byte a.out header through the byte
/// backing's window — byte-granular (no
/// page-alignment assumptions on file offsets).  This runs BEFORE
/// any mapping or freeing in both exec paths — an invalid image is a loud
/// Err with everything intact.  The backing abstracts the byte
/// source (devroot's paqfs image window, or a devmnt binary's staged
/// whole-file buffer).
fn read_aout(backing: &ByteBacking) -> Result<AoutHeader> {
    let mut hdr = [0u8; HDR_SIZE];
    let n = backing.read_at(0, &mut hdr)?;
    if n < HDR_SIZE {
        return Err("exec: short read of a.out header");
    }
    let h = parse_aout(&hdr)?;
    // The header's declared segment sizes must FIT the backing's
    // length — a truncated binary otherwise execs "successfully": the
    // pager's read_at clamps at EOF and page_in_from_image zero-fills
    // first, so the missing tail executes as zeros and the process dies
    // in a misleading place.  The donor fails the exec on a short
    // segment read; r9 fails it up front.  syms ride the image's length
    // semantics (a file claiming a symbol table it does not contain IS
    // truncated) even though exec never pages syms in.  (The sum cannot
    // overflow: four u32-derived u64s + 40.)
    let declared = HDR_SIZE as u64 + h.text + h.data + h.syms;
    if declared > backing.file_len() {
        return Err("exec: truncated binary");
    }
    Ok(h)
}

/// What a binary's header states before anything is mapped:
/// the image's table, and the heap — `[base, break)`, the one range a
/// break moves.  An a.out's is its bss, with the break standing at its
/// end; an ELF's is empty, at the page after the image.
struct Loaded {
    image: port::image::Image,
    heap: VirtRange,
}

/// The image a binary states, by its first bytes: an ELF64's program
/// headers when the magic is ELF's, else an a.out's header (whose own
/// magic check refuses what is neither).  Read whole and validated here,
/// in both paths, before any mapping or freeing — an invalid image is a
/// loud Err with everything intact.
fn read_image(backing: &ByteBacking) -> Result<Loaded> {
    let mut magic = [0u8; port::elf::MAGIC.len()];
    backing.read_at(0, &mut magic)?;
    if magic == port::elf::MAGIC {
        return read_elf(backing);
    }
    let aout = read_aout(backing)?;
    aout_loaded(&aout, backing.file_len())
}

/// The bytes an image parser must read plaintext: the ELF header plus its
/// program-header table, or the 40-byte a.out header.
fn header_prefix_len(head: &[u8]) -> Result<usize> {
    if head.starts_with(&port::elf::MAGIC) {
        if head.len() < port::elf::HEADER_SIZE {
            return Err("exec: short ELF64 header");
        }
        let header = port::elf::parse_header(head, port::elf::Machine::Aarch64)?;
        let (at, len) = header.table();
        at.checked_add(len).ok_or("exec: truncated binary")
    } else {
        Ok(HDR_SIZE)
    }
}

/// Build the byte backing for a mounted binary whose session speaks sealed
/// `BulkPage`.  The header and program headers are read normally; every
/// page-aligned `Exec`/`Rodata` page is then staged as ciphertext through
/// `devmnt::read_sealed_pages`, and only the remaining bytes are read
/// plaintext.
pub(crate) fn read_sealed_mnt_backing(
    c: &port::dat::Chan,
    cap: usize,
) -> Result<ByteBacking> {
    let transport =
        port::devmnt::sealed_transport(c).ok_or("exec: mount has no sealed transport")?;

    // The plaintext parse window: the first page, extended when the program
    // header table starts beyond it.  All exec reads are quiet: the whole
    // image stages under one generation, and the registration-time pump
    // below runs the cutover with every pager visible to its drain.
    let mut head = alloc::vec![0u8; PAGE_SIZE_4K];
    let n = port::devmnt::pread_quiet(c, 0, &mut head)?;
    head.truncate(n);
    if head.len() < HDR_SIZE {
        return Err("exec: short read of a.out header");
    }
    // A #! script has no image of its own: the pre-pass re-resolves the
    // interpreter, whose own mount decides whether its text is sealed.
    if head.starts_with(b"#!") {
        let file = port::devmnt::read_all(c, cap)?;
        return Ok(ByteBacking::Mnt { file: Arc::new(file) });
    }
    let keep = header_prefix_len(&head)?;
    if keep > head.len() {
        let mut tail = alloc::vec![0u8; keep - head.len()];
        let got = port::devmnt::pread_quiet(c, head.len() as u64, &mut tail)?;
        if got < tail.len() {
            return Err("exec: truncated binary");
        }
        head.extend_from_slice(&tail);
    }

    // Parse against a probe: the real truncation check runs later on the
    // finished backing, before anything is freed.
    let probe = ByteBacking::MntProbe { file: Arc::new(head.clone()), len: u64::MAX };
    let loaded = read_image(&probe)?;
    let mut sealed = Vec::new();
    for range in loaded.image.page_ranges() {
        let mut va = range.start();
        while va < range.end() {
            if let Some(info) = loaded.image.page(va) {
                if matches!(
                    info.kind,
                    port::image::ImageKind::Exec | port::image::ImageKind::Rodata
                ) && info.read.len > 0
                    && info.read.file_page().is_some()
                {
                    sealed.push((va, info.read.file_off, info.read.len));
                }
            }
            va += PAGE_SIZE_4K;
        }
    }
    if sealed.is_empty() {
        return Err("exec: no page-aligned text to seal");
    }
    let (mount_id, generation, keys) =
        transport.bulkpage_mount().ok_or("exec: mount has no bulkpage session")?;
    let mnt = port::devmnt::mnt_of(c).ok_or("exec: mount has no 9P session")?;

    let arch = Arc::new(crate::aead_fault::KernelFrames);
    let mut pages = Vec::with_capacity(sealed.len());
    let mut holes = Vec::with_capacity(sealed.len());
    for (va, file_off, len) in sealed {
        let pager: Arc<dyn port::pager_bridge::BulkPagePager> = Arc::new(
            port::pager_bridge::SealedSegmentPager::<1, crate::aead_fault::KernelFrames>::new(
                mount_id,
                va,
                0,
                Arc::new(port::pager_bridge::AeadBackingTable::<1>::new()),
                generation,
                keys.clone(),
                Arc::clone(&arch),
                true,
            ).for_image_page(len)?,
        );
        let staged = port::devmnt::read_sealed_pages(c, file_off, 1, Arc::clone(&pager))?;
        if staged.pages != 1 || (staged.data_len() as usize) < len {
            return Err("exec: short sealed text page");
        }
        let end = file_off.checked_add(len as u64).ok_or("exec: image offset overflow")?;
        holes.push((file_off, end));
        pages.push(port::pager_bridge::SealedImagePage { va, pager, mount_id });
    }
    holes.sort_unstable();

    // Every byte outside the sealed pages is ordinary plaintext at exec time.
    let mut file = port::devmnt::read_all_except_quiet(c, cap, &holes)?;
    let keep = keep.min(file.len());
    file[..keep].copy_from_slice(&head[..keep]);
    Ok(ByteBacking::MntSealed { file: Arc::new(file), pages, mnt })
}

/// Install the sealed exec pages in the pager registry once the new image's
/// tables stand, then run the deferred cutover: its drain now sees every
/// staged page before the retiring keys are scrubbed.
pub(crate) fn register_sealed_pages(
    pid: u64,
    pages: &[port::pager_bridge::SealedImagePage],
    mnt: Option<&Arc<port::devmnt::Mnt>>,
) {
    if pages.is_empty() {
        return;
    }
    let mount_id = pages[0].mount_id;
    for page in pages {
        port::pager_bridge::register_segment(port::pager_bridge::BulkPageSegment {
            pid,
            va_start: page.va,
            va_end: page.va + PAGE_SIZE_4K,
            pager: Arc::clone(&page.pager),
            mount_id: page.mount_id,
        });
    }
    println!("mesh: bulkpage exec staged mount={} pages={}", mount_id, pages.len());
    if let Err(msg) = port::pager_bridge::ensure_recovery_worker() {
        println!("mesh: pager recovery worker deferred: {msg}");
    }
    if let Some(mnt) = mnt
        && let Err(msg) = mnt.pump_rekey()
    {
        println!("mesh: bulkpage exec rekey deferred: {msg}");
    }
}

/// A static ELF64 as its header and its program headers state it: the
/// 64-byte header, then each program header through the backing's window
/// one at a time, whatever stride the table has.  [`port::elf`] knows the
/// format and refuses by name what r9 does not run; the table validates
/// the loads as one image under `USTOP`.  The heap begins at the page
/// after the whole image and stands empty there.
fn read_elf(backing: &ByteBacking) -> Result<Loaded> {
    let mut head = [0u8; port::elf::HEADER_SIZE];
    if backing.read_at(0, &mut head)? < port::elf::HEADER_SIZE {
        return Err("exec: short ELF64 header");
    }
    let header = port::elf::parse_header(&head, port::elf::Machine::Aarch64)?;
    let mut segs = Vec::new();
    for i in 0..header.phdrs {
        let mut ph = [0u8; port::elf::PHDR_SIZE];
        let at = header.phdr_at(i).ok_or("exec: truncated binary")? as u64;
        if backing.read_at(at, &mut ph)? < port::elf::PHDR_SIZE {
            return Err("exec: truncated binary");
        }
        if let Some(seg) = port::elf::load(&ph)? {
            segs.push(seg);
        }
    }
    let image = port::elf::image(segs, header.entry, backing.file_len(), USTOP)?;
    let floor = image.heap_floor();
    Ok(Loaded { image, heap: VirtRange::with_end(floor, floor) })
}

/// An a.out header's image and heap: the table — the text from its
/// mapping base with the 40-byte header riding it, the data as one
/// writable load — and the bss as the heap, from the data's end to the
/// bss's end, where the break stands.
fn aout_loaded(aout: &AoutHeader, file_len: u64) -> Result<Loaded> {
    let text_len = HDR_SIZE + aout.text as usize;
    let text_seg = port::image::ImageSeg {
        va: TEXT_MAP_BASE,
        mem_len: text_len,
        file_off: 0,
        file_len: text_len,
        exec: true,
        write: false,
    };
    let data_len = aout.data as usize;
    // With no data there is no writable load: the bss is the heap's alone.
    let image = if data_len == 0 {
        port::image::Image::new(&[text_seg], aout.entry as usize, file_len, USTOP)?
    } else {
        port::image::Image::new(
            &[
                text_seg,
                port::image::ImageSeg {
                    va: aout.data_va,
                    mem_len: data_len,
                    file_off: text_len,
                    file_len: data_len,
                    exec: false,
                    write: true,
                },
            ],
            aout.entry as usize,
            file_len,
            USTOP,
        )?
    };
    // The bss is the heap, and the break starts at its end.
    let heap =
        VirtRange::with_end(aout.data_va + data_len, aout.data_va + data_len + aout.bss as usize);
    Ok(Loaded { image, heap })
}

/// The segment map a loaded image makes: its table, its heap, the stack
/// window and its Tos, and the attached segments an exec leaves in place.
fn segments_for(loaded: Loaded, attached: Vec<AttachedSeg>) -> Segments {
    // Keep Tos above the downward-growing stack so deep frames cannot overwrite
    // cyclefreq or the thread-local slot.
    let stack = VirtRange::with_end(USTACKTOP - USTKSIZE, USTACKTOP - PAGE_SIZE_4K);
    let tos = VirtRange::with_end(USTACKTOP - PAGE_SIZE_4K, USTACKTOP);
    Segments { image: loaded.image, heap: loaded.heap, stack, tos, attached }
}

/// The segment map an a.out header states alone — what the tests build.
fn aout_segments(aout: &AoutHeader, file_len: u64, attached: Vec<AttachedSeg>) -> Result<Segments> {
    Ok(segments_for(aout_loaded(aout, file_len)?, attached))
}

/// Install private image pages, seed the stack and Tos, and return (user_sp,
/// tos_va). Only image replacement can supply surviving attachments.
fn install_image(
    proc: &mut Proc,
    source: ByteSource,
    name: &str,
    args: &[&[u8]],
    segments: Segments,
) -> Result<(usize, usize)> {
    // Record the segment map and the byte source.
    proc.segments = Some(segments);
    proc.set_name(name);
    // A new image's user FP/SIMD state starts at zero (q0-q31, FPCR,
    // FPSR): the saved copy, plus the live registers when this proc owns
    // them (exec_replace — the exec'ing proc is on the CPU); a proc built
    // by exec_into is not yet installed and gets it at install.
    crate::fpu::replace(&mut proc.fpsave, &crate::fpu::FpState::ZERO);
    // Record the argv for devproc's /proc/N/args (the
    // donor's p->args) — install_image is shared by exec_into (the
    // bootstrap path) and exec_replace (the EXEC syscall), so EVERY exec
    // records; the record replaces the prior image's.
    proc.record_argv(args);

    // A new exec generation, mixed into untouched-data cache keys.
    proc.exec_gen = proc.exec_gen.wrapping_add(1);

    // Seed writable loads and the initial heap, including data literals passed
    // directly to syscalls. `usermem` can also fault in and pin a buffer that
    // has since been evicted.
    proc.text_source = Some(source);
    map_private_eager(proc)?;

    // Seed Tos above the argument page so the stack grows away from it.
    seed_user_pages(proc, args)
}

/// One page exec maps eagerly: zeros, or the bytes a writable page
/// reads from the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EagerPage {
    Zeros,
    Data(port::image::PageRead),
}

/// What exec maps eagerly, in address order: every private page of the
/// image ([`port::image::Image::private_page_ranges`]: each writable
/// load's, and the heap's) with what the table says it reads.  A page
/// that reads nothing is zeros — a writable load's zero tail, or the
/// heap's.  A page two loads share takes the later load's permission
/// ([`port::image::Image::page`]); when that is read-only, the page is
/// the fault path's like any other of the image, and is none of this
/// walk's.
fn eager_pages(segments: &Segments) -> impl Iterator<Item = (usize, EagerPage)> + '_ {
    use port::image::ImageKind;
    segments
        .image
        .private_page_ranges(&segments.heap)
        .flat_map(|range| (range.start()..range.end()).step_by(PAGE_SIZE_4K))
        .filter_map(|page_va| match segments.image.page(page_va) {
            None | Some(port::image::PageInfo { kind: ImageKind::Bss, .. }) => {
                Some((page_va, EagerPage::Zeros))
            }
            Some(port::image::PageInfo { kind: ImageKind::Data, read }) => {
                Some((page_va, EagerPage::Data(read)))
            }
            Some(port::image::PageInfo { kind: ImageKind::Exec | ImageKind::Rodata, .. }) => None,
        })
}

/// Eager mapping of the image's private pages: a page of zeros is mapped
/// writable and logged (`SegKind::Bss`); a page holding file bytes is
/// mapped through its KZERO+PA kernel alias (the proc's table is
/// INACTIVE at exec — the alias is the correct edit path, mirroring
/// map_one_user_page), zeroed, given what the table says it reads
/// (byte-exact — a neighbouring load's bytes, or the file's trailing
/// syms, must never bleed into it), and logged (`SegKind::Data`) so
/// rfork's copy and exit's free cover them like any other mapping.
/// Reads ride the proc's byte source (the backing abstraction — paqfs
/// image window or the staged devmnt buffer).
fn map_private_eager(proc: &mut Proc) -> Result<()> {
    let Some(segments) = proc.segments.clone() else {
        return Err("exec: eager mapping with no segments");
    };
    for (page_va, page) in eager_pages(&segments) {
        match page {
            EagerPage::Zeros => {
                map_one_user_page(proc, page_va, Entry::rw_user_data(), SegKind::Bss)?;
            }
            EagerPage::Data(read) => {
                // Initialised data starts READ-ONLY (EL0 and EL1); the first
                // write fault promotes it to AllRw and marks it dirty.  The bytes are
                // written through the kernel KZERO+PA alias, never a writable user
                // mapping.
                let pa = map_one_user_page(proc, page_va, Entry::ro_user_data(), SegKind::Data)?;
                // SAFETY: pa was just allocated + mapped at KZERO+PA in the
                // kernel table by map_one_user_page above; the slice is exactly
                // that one page.
                let dst = unsafe {
                    core::slice::from_raw_parts_mut(
                        physaddr_as_ptr_mut_offset_from_kzero::<u8>(pa),
                        PAGE_SIZE_4K,
                    )
                };
                dst.fill(0);
                let source =
                    proc.text_source.as_ref().ok_or("exec: data page-in with no byte source")?;
                source
                    .read_at(read.file_off, &mut dst[read.into..read.into + read.len])
                    .map_err(|_| "exec: data page-in read failed")?;
                // Register the untouched page as droppable (evictable under
                // pressure until the first write).  The reverse-map entry goes in
                // BEFORE the frame: once the frame is cached it is droppable, and
                // an evictor finding no entry would treat it as unmapped and free
                // it under this proc (the mapping and its record are already in
                // place above).
                if let Some(cache) = crate::pagealloc::page_cache() {
                    let key =
                        segments.image.cache_key(source.image_id, proc.pid, proc.exec_gen, page_va);
                    if let Some(key) = key {
                        let entry =
                            port::pagecache::RmapEntry { proc_slot: proc.rmap_slot(), page_va };
                        cache.add_rmap(key, entry);
                        if cache.register_untouched_data(key, pa).is_err() {
                            cache.remove_rmap(key, entry);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// First exec: record the paqfs byte source for demand paging, install
/// private and seed pages, and leave the proc Ready with a forkret frame.
pub fn exec_into(
    proc: &mut Proc,
    image: &'static [u8],
    bin: &PaqDir,
    name: &str,
    args: &[&[u8]],
) -> Result<()> {
    let backing = ByteBacking::Paq { dir: bin.clone(), image };
    println!("exec_into: read_image");
    let loaded = read_image(&backing)?;
    let entry = loaded.image.entry() as u64;
    let segments = segments_for(loaded, Vec::new());
    println!("exec_into: segments");
    let source = ByteSource::new(backing);
    println!("exec_into: install_image");
    let (user_sp, tos_va) = install_image(proc, source, name, args, segments)?;
    println!("exec_into: installed");

    // The forkret-shaped frame at kstack_top - 288 (the published TrapFrame
    // stride): R0 = tos, SP = seeded user stack, PC = entry, PSR = 0 (EL0t),
    // LR = 0 — the boot path erets into EL0 from exactly this frame, and
    // the first instruction fetch faults into fault.rs's text page-in.
    let frame = seed_exec_frame(proc.kstack_top, entry, user_sp as u64, tos_va as u64);
    proc.frame = frame;
    proc.state = ProcState::Ready;
    println!("exec_into: enqueue");
    // The frame-seeded proc is now schedulable — enter it into
    // the run queues (Ready ⟺ enqueued; an idle CPU is IPI'd).  The
    // bootstrap first proc's entry goes stale when activate_first makes
    // it Running directly (pick_next skips non-Ready entries); every
    // other consumer (rfork-free child construction — the churn driver,
    // later exec'd children) is picked off the queue.
    crate::proc::enqueue_ready(proc.pid);
    println!("exec_into: done");
    Ok(())
}

/// The donor sysexec close-on-exec sweep (x86_64 exec.rs's twin): take
/// every cexec-marked fd out of the table and close-dispatch it OUTSIDE
/// the group lock (the fdgrp leaf-lock rule; a devmnt close can block).
/// A shared fd group (rfork without RFFDG) closes the slots for every
/// sharer — the donor's fdclose mutates up->fgrp the same way.
fn close_on_exec_fds(proc: &mut Proc) {
    let taken = {
        let node = port::mcslock::LockNode::new();
        proc.fd_group.lock(&node).take_cexec()
    };
    for c in taken {
        port::namec::close_chan(&c);
    }
}

/// The EXEC syscall's full entry: the #! pre-pass in front of
/// exec_replace (the x86_64 exec_with_shebang, `Ureg` -> `TrapFrame`).
/// After the header read and BEFORE parse_aout's magic check, a file
/// whose first two bytes are hash-bang re-execs the interpreter: the #!
/// line's tokens become the leading argv (argv[0] substituted by
/// `elem`), the script path lands after them, the caller's argv follows
/// — then the interpreter's header is read and parsed in place of the
/// script's (the donor "read a new header from the file indicated by
/// the #!").  `resolve` is the syscall layer's namespace half (namec +
/// OEXEC open + backing); `name` (the original file's leaf) stays the
/// proc's name across every hop (donor: elem is taken once, before the
/// #! branch, and `up->text = elem`).  A file without the two marker
/// bytes goes straight to exec_replace unchanged.
/// The interpreter-resolution seam passed to [`exec_with_shebang`].
pub type ShebangResolve<'a, E> =
    &'a mut dyn FnMut(&mut Proc, &[u8]) -> core::result::Result<ByteBacking, E>;

pub fn exec_with_shebang<E: From<&'static str>>(
    proc: &mut Proc,
    backing: ByteBacking,
    file: &[u8],
    name: &str,
    args: &[&[u8]],
    frame: &mut TrapFrame,
    resolve: ShebangResolve<'_, E>,
) -> core::result::Result<u64, E> {
    // The pre-pass loop: after each expansion's header read, BEFORE
    // parse_aout's magic check, branch on the first two bytes.  `file`
    // and `name` stay the ORIGINAL exec's across every hop (the donor
    // takes elem once, before the #! branch — sysproc.c:278 — and
    // seeds up->text with it); each hop's caller argv is the previous
    // hop's product, so the donor rule composes across recursion.
    let mut backing = backing;
    let mut staged: Vec<Vec<u8>> = args.iter().map(|a| a.to_vec()).collect();
    for depth in 0..=MAX_SHEBANG_DEPTH {
        let mut head = [0u8; HDR_SIZE];
        let n = backing.read_at(0, &mut head).map_err(E::from)?;
        let slices: Vec<&[u8]> = staged.iter().map(|a| a.as_slice()).collect();
        match shebang_pass(&head, n, file, name.as_bytes(), &slices).map_err(E::from)? {
            None => break,
            Some(script) => {
                if depth == MAX_SHEBANG_DEPTH {
                    // The donor's implicit one-hop protection (the
                    // post-#! magic check) made explicit: a third
                    // expansion is a loud reject.
                    return Err(E::from("exec: hash-bang recursion too deep"));
                }
                // "read a new header from the file indicated by the #!"
                // (sysproc.c:313): the interpreter resolves through the
                // caller's namespace seam and its header is read on
                // the next iteration.
                backing = resolve(proc, &script.interpreter)?;
                staged = script.argv;
            }
        }
    }
    let final_args: Vec<&[u8]> = staged.iter().map(|a| a.as_slice()).collect();
    exec_replace(proc, backing, name, &final_args, frame).map_err(E::from)
}

/// EXEC behind a running process (Plan 9 sysexec
/// semantics): REPLACE the caller's image with the binary carried by
/// `backing` (the byte-source abstraction — devroot's paqfs image
/// entry, or a devmnt binary's staged whole-file buffer).
///
/// Ordering: PARSE the new
/// image's a.out first (plus every other fallible pre-check), FREE the old
/// mappings second, SEED third — so a validation failure returns -1/errstr
/// with the old image intact, and the live-frame rewrite happens only after
/// a fully seeded new image.  On success the caller's trap frame is
/// rewritten in place (R0 = tos, SP → the new seed stack, PC = the new
/// entry, PSR = 0 / EL0t, LR = 0) and dispatch's return erets into the new
/// image — success never returns to the old image (donor exec semantics).
/// The proc keeps its pid, kstack, root table, and fd table (fds survive
/// exec, Plan 9 convention).
///
/// seed_user_pages's pagealloc/map_to calls remain fallible AFTER
/// the free (the earlier "seed can no longer fail" invariant was false).
/// A post-free failure cannot return -1 — the trap frame's pc/sp name
/// freed text pages — so it kills the process loudly via the exit tail
/// (the fault-kill shape), not a limping return into a half-installed
/// segment map.
///
/// Returns the new tos_va: the handler passes it up so dispatch's
/// `frame.x0 = result` writeback AGREES with the seeded x0 by construction.
pub fn exec_replace(
    proc: &mut Proc,
    backing: ByteBacking,
    name: &str,
    args: &[&[u8]],
    frame: &mut TrapFrame,
) -> Result<u64> {
    // PARSE first.
    let loaded = read_image(&backing)?;
    let sealed_pages = backing.sealed_pages().to_vec();
    let sealed_mnt = backing.sealed_mnt().cloned();
    // Every remaining VALIDATION check runs BEFORE the free: the seed-fit
    // arithmetic.  (seed_user_pages's pagealloc/map_to allocations
    // remain fallible AFTER the free — the "can no longer fail" invariant
    // this comment previously claimed was false — so a post-free failure
    // kills via the exit tail below rather than returning -1 to a trap
    // frame whose pc/sp name freed text pages.)
    check_seed_fit(args)?;

    // Exec's division of the attached segments, BEFORE
    // anything is freed: one with SG_CEXEC, or meeting the new image,
    // is released with everything else; the rest are inherited with
    // their pages — off the log and out of the table here, so that
    // free_user_mappings never frees their frames, and back once the
    // new image's tables stand.
    // The new image's segment map, built and validated while the old one
    // still stands: nothing of it can fail after the free.
    let entry = loaded.image.entry() as u64;
    let mut segments = segments_for(loaded, Vec::new());
    let attached =
        proc.segments.as_ref().map(|segments| segments.attached.clone()).unwrap_or_default();
    let (kept, released) =
        crate::sharedseg::prepare_exec_partition(proc, &attached, &segments.image_ranges())?;
    let kept_count = kept.len();
    crate::swap_arch::ensure_kept_private_attached_resident(proc, &kept)?;
    let kept_records = proc.detach_attached_pages(&kept);
    segments.attached = kept;
    if !released.is_empty() && crate::debugflags::proc_trace() {
        port::println!(
            "exec: releasing {} attached segment(s), keeping {}",
            released.len(),
            kept_count
        );
    }

    // Close on exec (the donor sysexec `fdclose(i, CCEXEC)` loop, 9k
    // sysproc.c:519-523; x86_64's placement): after every validation
    // check, so a failed exec closes nothing, and BEFORE the segment
    // frees, because a devmnt close can RPC-block and needs the address
    // space live.  Every fd whose chan carries the OCEXEC mark leaves
    // the table.  libthread's procexec depends on it: its exec-status
    // pipe write end is opened OWRITE|OCEXEC, and the parent's status
    // read only sees EOF when the exec'ed child's copy closes here.
    // Clear stale handler addresses and queued notes after validation but before
    // the close-on-exec sweep. Closing a descriptor can tell a parent that exec
    // succeeded; notes posted in response must survive.
    proc.notify_handler = None;
    proc.note_queue.clear();
    proc.note_ureg = 0;
    proc.notified = false;
    proc.note_stack = None;
    proc.last_note_len = 0;

    close_on_exec_fds(proc);

    // FREE second: unmap every current user mapping from the (active) root
    // table and deallocate the phys pages; drop the old segment records and
    // byte source.  (proc.free_user_mappings clears each leaf BEFORE
    // freeing its page — no stale translation can point at recycled pages.)
    proc.free_user_mappings();
    proc.private_space = crate::swap_arch::alloc_space();
    // The released attached segments' handles go with them;
    // the inherited ones keep theirs.
    for segment in &released {
        if let Some(id) = segment.segment {
            crate::sharedseg::release(id);
        }
    }
    // SEED third: fresh seed-stack + Tos pages, new segment records, new
    // byte source.  A failure HERE is post-free: returning
    // -1 would eret into a trap frame whose pc/sp name freed text pages,
    // so the process dies loudly via the exit tail (the fault-kill
    // shape — the parent reaps the wait record like any other death).
    let source = ByteSource::new(backing);
    let (user_sp, tos_va) = match install_image(proc, source, name, args, segments) {
        Ok(v) => v,
        Err(msg) => {
            println!("exec: post-free seed failed ({msg}) — killing pid {}", proc.pid);
            proc.free_detached_pages(&kept_records);
            crate::syscall::exit_tail(proc, msg.as_bytes());
        }
    };
    // The inherited attached segments' pages go back into the new
    // image's tables, each with its own leaf.
    if let Err(msg) = proc.remap_attached_pages(&kept_records) {
        println!(
            "exec: an attached segment's pages could not go back ({msg}) — killing pid {}",
            proc.pid
        );
        proc.free_detached_pages(&kept_records);
        crate::syscall::exit_tail(proc, msg.as_bytes());
    }

    // DIST-16: the sealed exec pages enter the registry only once the new
    // image's tables stand, so no fault can race the install.
    register_sealed_pages(proc.pid, &sealed_pages, sealed_mnt.as_ref());

    // REWRITE THE LIVE TRAP FRAME in place — the dispatch return path's
    // restore + eret enters the new image.
    frame.seed_el0_entry(tos_va as u64, user_sp as u64, entry);
    Ok(tos_va as u64)
}

/// The pre-free seed-fit check: mirrors seed_user_pages's arithmetic so
/// exec_replace never fails for ARG-SHAPE reasons after the old image is
/// freed (post-free ALLOCATION failures kill via the exit tail).
/// The strings grow down from seed_args_va (the foot of the Tos page)
/// through the eager stack pages, then the [argc][argv…]…[nil] array loses
/// up to 15 bytes to the !0xf alignment before its 8*(argc+2) bytes must
/// fit below them.  Nothing is left to a count.
fn check_seed_fit(args: &[&[u8]]) -> Result<()> {
    if args.len() > MAX_EXEC_ARGS {
        return Err("exec: too many args");
    }
    let mut strings = 0usize;
    for arg in args {
        let cost = arg.len().checked_add(1).ok_or("exec: args overflow the initial stack")?;
        strings = strings.checked_add(cost).ok_or("exec: args overflow the initial stack")?;
    }
    let usable =
        seed_args_va().checked_sub(stack_floor()).ok_or("exec: args overflow the initial stack")?;
    let aligned = usable
        .checked_sub(strings)
        .map(|room| room & !0xf)
        .ok_or("exec: args overflow the initial stack")?;
    let slots = args
        .len()
        .checked_add(2)
        .and_then(|n| n.checked_mul(8))
        .and_then(|n| n.checked_add(15).map(|x| x & !0xf))
        .ok_or("exec: args overflow the initial stack")?;
    if slots > aligned {
        return Err("exec: args overflow the initial stack");
    }
    Ok(())
}

/// Map the eager stack pages and Tos. Write through their kernel aliases so
/// the same path works for both the inactive first-exec root and the live
/// root used by exec replacement. Return (user_sp, tos_va).
fn seed_user_pages(proc: &mut Proc, args: &[&[u8]]) -> Result<(usize, usize)> {
    if args.len() > MAX_EXEC_ARGS {
        return Err("exec: too many args");
    }
    let floor = stack_floor();
    let args_top = seed_args_va();
    for i in 0..STACK_EAGER_PAGES - 1 {
        let va = args_top.checked_sub((i + 1) * PAGE_SIZE_4K).ok_or("exec: stack seed overflow")?;
        map_one_user_page(proc, va, Entry::rw_user_data(), SegKind::Stack)?;
    }
    let tos_page_va = USTACKTOP - PAGE_SIZE_4K;
    let _tos_page_pa = map_one_user_page(proc, tos_page_va, Entry::rw_user_data(), SegKind::Tos)?;

    // Tos is 16-byte aligned in its own page. Only `cyclefreq` is initialized to
    // a nonzero value on virt.
    let tos_va = (USTACKTOP - TOS_SIZE) & !0xf;
    // virt is the userland venue (dev_exec); the other boards compile this
    // loader for their host-test leg and have no generic timer module.
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    {
        let cyclefreq = crate::platform::timer::raw_counter_freq();
        // SAFETY: map_one_user_page installed the writable kernel alias. The
        // eight-byte cyclefreq at offset 40 fits inside the 88-byte Tos.
        unsafe {
            let kbase = physaddr_as_ptr_mut_offset_from_kzero::<u8>(_tos_page_pa) as usize;
            ((kbase + (tos_va + TOS_CYCLEFREQ - tos_page_va)) as *mut u64)
                .write_unaligned(cyclefreq);
        }
    }

    // Write [argc][argv0]…[nil] + strings through the eager pages' kernel
    // aliases.  Layout ascending from user_sp (the 9front execregs contract —
    // libc main9.s/_callmain consumes exactly this):
    //   user_sp+0: argc; then the argv pointers; then nil; strings above.
    // The strings pack top-down from the foot of the Tos page in argument
    // order, down through as many eager stack pages as they take.
    let mut cursor = args_top;
    let mut arg_ptrs = Vec::with_capacity(args.len());
    for arg in args {
        let len = arg.len();
        let next = cursor
            .checked_sub(len)
            .and_then(|c| c.checked_sub(1))
            .ok_or("exec: args overflow the initial stack")?;
        if next < floor {
            return Err("exec: args overflow the initial stack");
        }
        cursor = next;
        let nul = cursor.checked_add(len).ok_or("exec: args overflow the initial stack")?;
        write_stack_bytes(proc, cursor, arg)?;
        write_stack_bytes(proc, nul, &[0])?;
        arg_ptrs.push(cursor);
    }
    cursor &= !0xf; // align the pointer array
    let argc = args.len();
    let slots = argc
        .checked_add(2)
        .and_then(|n| n.checked_mul(8))
        .ok_or("exec: args overflow the initial stack")?;
    let sp = cursor
        .checked_sub(slots)
        .map(|s| s & !0xf)
        .ok_or("exec: args overflow the initial stack")?;
    if sp < floor {
        return Err("exec: args overflow the initial stack");
    }
    cursor = sp;
    let mut block = Vec::with_capacity(slots);
    block.extend_from_slice(&(argc as u64).to_le_bytes());
    for p in &arg_ptrs {
        block.extend_from_slice(&(*p as u64).to_le_bytes());
    }
    block.extend_from_slice(&0u64.to_le_bytes());
    write_stack_bytes(proc, cursor, &block)?;
    Ok((cursor, tos_va))
}

/// Write `bytes` to the proc's eager stack at `va`, across page boundaries.
/// Every page of the span must already be mapped (the seed writes only into
/// the eager stack); the write goes through each page's kernel alias, which
/// is right for a table that is not the active one.
fn write_stack_bytes(proc: &Proc, va: usize, bytes: &[u8]) -> Result<()> {
    let mut done = 0usize;
    while done < bytes.len() {
        let at = va.checked_add(done).ok_or("exec: stack seed overflow")?;
        let page = at & !(PAGE_SIZE_4K - 1);
        let rec = proc.mapping_log.get(page).ok_or("exec: stack seed page missing")?;
        let n = (PAGE_SIZE_4K - (at - page)).min(bytes.len() - done);
        // SAFETY: the mapping record names a page map_one_user_page mapped
        // r/w in the kernel table at KZERO+pa; (at - page) + n <= PAGE_SIZE_4K,
        // so the n bytes written lie inside that one page's alias; the source
        // is an owned kernel slice and never overlaps the proc's stack page.
        unsafe {
            ptr::copy_nonoverlapping(
                bytes.as_ptr().add(done),
                physaddr_as_ptr_mut_offset_from_kzero::<u8>(PhysAddr::new(rec.phys as u64))
                    .add(at - page),
                n,
            );
        }
        done += n;
    }
    Ok(())
}

/// Install the user leaf and a writable kernel alias, then zero the frame and
/// publish the log record.
fn map_one_user_page(
    proc: &mut Proc,
    va: usize,
    entry: Entry,
    kind: SegKind,
) -> Result<PhysAddr> {
    let pa = pagealloc::allocate_physpage().map_err(|_| "exec: page alloc failed")?;
    // SAFETY: the proc owns a live root mapped at KZERO + PA. The process is
    // either not yet runnable or executing its own replacement here. `map_to`
    // handles both inactive and current roots.
    unsafe {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        if (*proc.root_table)
            .map_to(
                &mut physalloc,
                &mut vmt,
                entry.with_phys_addr(pa),
                va,
                PageSize::Page4K,
                RootPageTableType::User,
            )
            .is_err()
        {
            let _ = pagealloc::deallocate_physpage(pa);
            return Err("exec: user page map failed");
        }
    }
    {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        if vm::kernel_pagetable()
            .map_phys_range(
                &mut physalloc,
                &mut vmt,
                "execpage",
                &PhysRange::with_pa_len(pa, PAGE_SIZE_4K),
                vm::VaMapping::Offset(KZERO),
                Entry::rw_kernel_data(),
                PageSize::Page4K,
                RootPageTableType::Kernel,
            )
            .is_err()
        {
            // SAFETY: the same live root still owns the unrecorded leaf. Clear it before
            // returning the frame to the allocator.
            unsafe {
                let _ = (*proc.root_table).map_to(
                    &mut physalloc,
                    &mut vmt,
                    Entry::empty(),
                    va,
                    PageSize::Page4K,
                    RootPageTableType::User,
                );
            }
            let _ = pagealloc::deallocate_physpage(pa);
            return Err("exec: kernel alias map failed");
        }
    }
    // SAFETY: pa's KZERO+PA alias was just mapped r/w in the kernel
    // table above; one full page is zeroed.
    unsafe { ptr::write_bytes(physaddr_as_ptr_mut_offset_from_kzero::<u8>(pa), 0, PAGE_SIZE_4K) };
    if proc.mapping_log
        .insert(MappingRecord::at(va, pa.addr() as usize, kind))
        .is_err()
    {
        // Roll back here: the exit walk cannot find an unrecorded page.
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        // SAFETY: proc.root_table names the proc's own root table (the
        // construction invariant), as in the map above.
        unsafe {
            let _ = (*proc.root_table).map_to(
                &mut physalloc,
                &mut vmt,
                Entry::empty(),
                va,
                PageSize::Page4K,
                RootPageTableType::User,
            );
        }
        let _ = pagealloc::deallocate_physpage(pa);
        return Err("exec: mapping record failed");
    }
    Ok(pa)
}

/// Seed the forkret frame. Subtracting the 288-byte TrapFrame stride from the
/// kernel stack top preserves 16-byte alignment.
pub fn seed_exec_frame(
    kstack_top: usize,
    entry: u64,
    user_sp: u64,
    tos_va: u64,
) -> *mut TrapFrame {
    let frame_ptr = (kstack_top - core::mem::size_of::<TrapFrame>()) as *mut TrapFrame;
    // SAFETY: the frame sits at the top of the proc's freshly-mapped
    // kstack (288 bytes below kstack_top — mapped by construction);
    // nothing else aliases it until the first eret.
    let frame = unsafe { &mut *frame_ptr };
    *frame = TrapFrame::zeroed();
    frame.seed_el0_entry(tos_va, user_sp, entry);
    frame_ptr
}

// Host tests exercise the shebang parser without constructing a process.
#[cfg(test)]
mod shebang_tests {
    use super::{MAX_EXEC_ARGS, R_MAGIC_AARCH64, ShebangExec, shebang_pass};
    use alloc::vec;
    use alloc::vec::Vec;

    /// A file head carrying `line`, padded with 'x' past the #! region
    /// (the head a real backing read delivers: at least the 40-byte
    /// a.out header read).
    fn shebang_head(line: &[u8]) -> Vec<u8> {
        let mut v = vec![b'x'; 40.max(line.len())];
        v[..line.len()].copy_from_slice(line);
        v
    }

    /// listen's blind execl shape: the caller argv is [script, serv, proto].
    const SCRIPT: &[u8] = b"/bin/service/tcp17010";
    const ELEM: &[u8] = b"tcp17010";

    #[test]
    fn shebang_non_marker_heads_yield_no_rewrite() {
        // A real 7l a.out header: the plain path proceeds unchanged.
        let mut h = [0u8; 40];
        h[0..4].copy_from_slice(&R_MAGIC_AARCH64.to_be_bytes());
        assert_eq!(shebang_pass(&h, 40, b"/arm64/bin/rc", b"rc", &[b"/arm64/bin/rc"]), Ok(None));
        // Text that is not a #! line, and a lone '#'.
        assert_eq!(shebang_pass(&shebang_head(b"# comment\n"), 40, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
        assert_eq!(shebang_pass(b"!#/bin/rc\n", 10, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
        // n < 2: never a script; read_aout's short-read error owns it.
        let head = shebang_head(b"#!/bin/rc\n");
        assert_eq!(shebang_pass(&head[..1], 1, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
        assert_eq!(shebang_pass(&[], 0, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
    }

    #[test]
    fn shebang_one_token_builds_the_donor_argv_order() {
        let head = shebang_head(b"#!/bin/rc\n");
        let pass = shebang_pass(&head, 40, SCRIPT, ELEM, &[SCRIPT, b"17010", b"tcp"])
            .expect("loud reject-free pass")
            .expect("the script sniffs as a script");
        assert_eq!(pass.interpreter, b"/bin/rc");
        assert_eq!(
            pass.argv,
            vec![
                b"tcp17010".to_vec(),
                b"/bin/service/tcp17010".to_vec(),
                b"17010".to_vec(),
                b"tcp".to_vec(),
            ]
        );
    }

    /// `#!/bin/rc -x` on file `f` with caller argv [f, a]: the
    /// interpreter is /bin/rc, and the argv is [elem, -x, f, a] -- the
    /// donor puts the script's name (elem) where the interpreter path
    /// was, keeps the flag tokens, then the script path, then the
    /// caller's argv[1..].
    #[test]
    fn shebang_flag_tokens_precede_the_script_path() {
        let head = shebang_head(b"#!/bin/rc -x\n");
        let pass = shebang_pass(&head, 40, b"f", b"f", &[b"f", b"a"]).expect("pass").expect("script");
        assert_eq!(
            pass,
            ShebangExec {
                interpreter: b"/bin/rc".to_vec(),
                argv: vec![b"f".to_vec(), b"-x".to_vec(), b"f".to_vec(), b"a".to_vec()],
            }
        );
        // Tabs and runs of blanks separate tokens; empty runs are skipped.
        let head = shebang_head(b"#! /bin/rc \t-x  \n");
        let pass = shebang_pass(&head, 40, b"f", b"f", &[b"f", b"a"]).expect("pass").expect("script");
        assert_eq!(pass.interpreter, b"/bin/rc");
        assert_eq!(pass.argv, vec![b"f".to_vec(), b"-x".to_vec(), b"f".to_vec(), b"a".to_vec()]);
    }

    #[test]
    fn shebang_unterminated_line_is_rejected() {
        // No newline within the 32-byte bound: the filler buries it.
        let head = shebang_head(b"#!/bin/rc -x");
        assert_eq!(
            shebang_pass(&head, 40, SCRIPT, ELEM, &[SCRIPT]),
            Err("exec: bad header (hash-bang line unterminated)")
        );
        // A newline at byte 32 is one past the bound (the line with its
        // newline must close within 32 bytes); at byte 31 it closes.
        let mut long = vec![b'a'; 40];
        long[0] = b'#';
        long[1] = b'!';
        long[32] = b'\n';
        assert!(shebang_pass(&long, 40, SCRIPT, ELEM, &[SCRIPT]).is_err());
        long[32] = b'a';
        long[31] = b'\n';
        assert!(shebang_pass(&long, 40, SCRIPT, ELEM, &[SCRIPT]).unwrap().is_some());
        // The bound follows the bytes actually read, not the buffer.
        let head = shebang_head(b"#!/bin/rc\n");
        assert!(shebang_pass(&head, 5, SCRIPT, ELEM, &[SCRIPT]).is_err());
    }

    #[test]
    fn shebang_empty_token_lists_are_rejected() {
        for line in [&b"#!\n"[..], &b"#!   \n"[..], &b"#!\t\n"[..]] {
            let head = shebang_head(line);
            assert_eq!(
                shebang_pass(&head, line.len(), SCRIPT, ELEM, &[SCRIPT]),
                Err("exec: bad header (empty hash-bang line)")
            );
        }
    }

    /// The MAX_EXEC_ARGS bound: the #! line is bounded by 32 bytes, so growth
    /// past it rides the caller's argv.  Exactly MAX_EXEC_ARGS is accepted;
    /// one more is the loud reject, never a truncation.
    #[test]
    fn shebang_argv_growth_respects_max_args() {
        // [elem, -x, file] = 3 from the sniff; the caller's argv[1..] supplies
        // the rest up to the shared MAX_EXEC_ARGS bound.
        let head = shebang_head(b"#!/bin/rc -x\n");
        let mut caller: Vec<Vec<u8>> = vec![SCRIPT.to_vec()];
        for i in 0..MAX_EXEC_ARGS - 3 {
            caller.push(vec![b'a'; 2 + i % 3]);
        }
        let slices: Vec<&[u8]> = caller.iter().map(|a| a.as_slice()).collect();
        let pass = shebang_pass(&head, 40, SCRIPT, ELEM, &slices)
            .expect("MAX_EXEC_ARGS args is at the bound")
            .expect("script");
        assert_eq!(pass.argv.len(), MAX_EXEC_ARGS);
        caller.push(b"one-too-many".to_vec());
        let over: Vec<&[u8]> = caller.iter().map(|a| a.as_slice()).collect();
        assert_eq!(shebang_pass(&head, 40, SCRIPT, ELEM, &over), Err("exec: too many args"));
    }
}

#[cfg(test)]
mod exec_args_tests {
    use super::{
        EXEC_ARGS_BYTES, MAX_EXEC_ARG_LEN, MAX_EXEC_ARGS, STACK_EAGER_PAGES, USTACKTOP,
        check_seed_fit, seed_args_va, stack_floor,
    };
    use alloc::vec;
    use alloc::vec::Vec;
    use port::mem::PAGE_SIZE_4K;

    #[test]
    fn seed_layout_matches_the_exec_args_budget() {
        assert_eq!(EXEC_ARGS_BYTES, (STACK_EAGER_PAGES - 1) * PAGE_SIZE_4K);
        assert_eq!(seed_args_va(), USTACKTOP - PAGE_SIZE_4K);
        assert_eq!(stack_floor(), USTACKTOP - STACK_EAGER_PAGES * PAGE_SIZE_4K);
        assert_eq!(seed_args_va() - stack_floor(), EXEC_ARGS_BYTES);
        assert!(EXEC_ARGS_BYTES >= 64 * 1024 && EXEC_ARGS_BYTES <= 256 * 1024);
        assert!(MAX_EXEC_ARGS >= 1024);
        assert!(MAX_EXEC_ARG_LEN >= 4096);
    }

    #[test]
    fn check_seed_fit_accepts_256_args_and_2kib_arg() {
        let owned: Vec<Vec<u8>> = (0..256usize).map(|i| vec![b'a'; 4 + i % 17]).collect();
        let slices: Vec<&[u8]> = owned.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Ok(()), "256 args fit the initial stack");

        let arg = vec![b'x'; 2048];
        assert_eq!(check_seed_fit(&[arg.as_slice()]), Ok(()), "a 2 KiB single arg fits");

        let many = vec![vec![b'a'; 3]; 1024];
        let slices: Vec<&[u8]> = many.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Ok(()), "1024 small args fit");
    }

    #[test]
    fn check_seed_fit_refuses_count_arg_length_and_total_excess() {
        // argc over MAX_EXEC_ARGS: tiny args fit the byte budget but not the
        // shared count limit.
        let many = vec![vec![b'a'; 1]; MAX_EXEC_ARGS + 1];
        let slices: Vec<&[u8]> = many.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Err("exec: too many args"));

        // One argument over the per-arg / total budget.
        let long = vec![b'x'; MAX_EXEC_ARG_LEN];
        assert_eq!(
            check_seed_fit(&[long.as_slice()]),
            Err("exec: args overflow the initial stack")
        );

        // Total argv over the eager stack, each arg individually small:
        // 130 * 2 KiB = 260 KiB > EXEC_ARGS_BYTES.
        let chunks = vec![vec![b'x'; 2048]; 130];
        let slices: Vec<&[u8]> = chunks.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Err("exec: args overflow the initial stack"));
    }

    #[test]
    fn check_seed_fit_boundary_is_exact() {
        // The longest fitting single argument consumes EXEC_ARGS_BYTES minus
        // 33 bytes (its NUL plus aligned argc/argv[0]/nil slots).
        assert_eq!((EXEC_ARGS_BYTES - (EXEC_ARGS_BYTES - 33) - 1) & !0xf, 32);
        assert_eq!((EXEC_ARGS_BYTES - (EXEC_ARGS_BYTES - 32) - 1) & !0xf, 16);
        let fits = vec![vec![b'x'; EXEC_ARGS_BYTES - 33]];
        let slices: Vec<&[u8]> = fits.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Ok(()), "the longest argument that fits");
        let over = vec![vec![b'x'; EXEC_ARGS_BYTES - 32]];
        let slices: Vec<&[u8]> = over.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Err("exec: args overflow the initial stack"));
    }
}

/// The loadable-segment table an a.out header fills, pinned
/// against the three ranges it stands beside — the consumers still read
/// those, and each crosses to the table on this.
#[cfg(test)]
mod table_tests {
    use super::{
        EagerPage, HDR_SIZE, INITTEXT, R_MAGIC_AARCH64, SegKind, TEXT_MAP_BASE, USTOP,
        aout_segments, eager_pages, parse_aout, read_image, segments_for,
    };
    use alloc::vec::Vec;
    use port::image::{ImageKind, PageRead};
    use port::mem::{PAGE_SIZE_4K, VirtRange};

    /// Build a synthetic 40-byte a.out header: magic/text/data/bss/syms
    /// BE u32s, the vestigial entry u32 at 20, spsz/pcsz at 24/28, and
    /// the REAL entry BE u64 at bytes 32..39 (the HDR_MAGIC layout).
    fn aout_header(magic: u32, text: u32, data: u32, bss: u32, syms: u32, entry: u64) -> [u8; 40] {
        let mut h = [0u8; 40];
        h[0..4].copy_from_slice(&magic.to_be_bytes());
        h[4..8].copy_from_slice(&text.to_be_bytes());
        h[8..12].copy_from_slice(&data.to_be_bytes());
        h[12..16].copy_from_slice(&bss.to_be_bytes());
        h[16..20].copy_from_slice(&syms.to_be_bytes());
        h[32..40].copy_from_slice(&entry.to_be_bytes());
        h
    }

    fn as_seg_kind(kind: ImageKind) -> SegKind {
        match kind {
            ImageKind::Exec => SegKind::Text,
            ImageKind::Rodata => SegKind::Rodata,
            ImageKind::Data => SegKind::Data,
            ImageKind::Bss => SegKind::Bss,
        }
    }

    /// For every byte of several images, the table an a.out header fills
    /// classifies as the three ranges did.  The ranges are gone from
    /// `Segments`, the last consumers having crossed to the table; the
    /// rule they were read by is kept here, as this pin's oracle: text to
    /// its page-rounded end, the data to its end and on through the page
    /// that holds it but never past the bss's end, the bss to its end.
    #[test]
    fn the_table_an_aout_fills_classifies_as_the_ranges_did() {
        // text, data, bss: page-aligned and ragged ends, no data, bss
        // alone, no bss, a bss too short to fill the data's last page, the
        // text ending on the data's own 64 KiB boundary.
        let shapes = [
            (0x1000u32, 0x100u32, 0x80u32),
            (0x1234, 0x1800, 0x1000),
            (0x1000, 0, 0),
            (0x1000, 0, 0x8000),
            (0x1000, 0x800, 0),
            (0x1000, 0x800, 0x100),
            (0xffd8, 0x1234, 0x100),
            (0x8000, 0x1000, 0x1000),
            (0x8001, 0x2001, 0x2001),
        ];
        for (text, data, bss) in shapes {
            let h = aout_header(R_MAGIC_AARCH64, text, data, bss, 0, INITTEXT as u64);
            let a = parse_aout(&h).expect("the header parses");
            let file_len = HDR_SIZE as u64 + a.text + a.data;
            let s = aout_segments(&a, file_len, Vec::new()).expect("the table stands");

            // The table is the header: its entry, its text with the header
            // riding it, its data at the data VA, and nothing more.
            assert_eq!(s.image.entry(), a.entry as usize);
            assert_eq!(s.image.segs()[0].va, TEXT_MAP_BASE);
            assert_eq!(s.image.segs()[0].end(), TEXT_MAP_BASE + HDR_SIZE + text as usize);
            let data_end = a.data_va + data as usize;
            let bss_end = data_end + bss as usize;
            if data == 0 {
                assert_eq!(s.image.segs().len(), 1);
            } else {
                assert_eq!(s.image.segs().len(), 2);
                assert_eq!(s.image.segs()[1].va, a.data_va);
                assert_eq!(s.image.segs()[1].file_end(), data_end);
                assert_eq!(s.image.segs()[1].end(), data_end);
            }
            // The bss is the heap the table is asked beside.
            assert_eq!((s.heap.0.start, s.heap.0.end), (data_end, bss_end));

            // Every boundary byte and its neighbours, and a stride between.
            let text_end = INITTEXT + text as usize;
            let mut ats = Vec::new();
            for edge in [
                TEXT_MAP_BASE,
                INITTEXT,
                text_end,
                text_end.next_multiple_of(PAGE_SIZE_4K),
                a.data_va,
                data_end,
                data_end.next_multiple_of(PAGE_SIZE_4K),
                bss_end,
                bss_end.next_multiple_of(PAGE_SIZE_4K),
            ] {
                ats.extend([edge - 1, edge, edge + 1]);
            }
            ats.extend((TEXT_MAP_BASE..bss_end + 0x3000).step_by(0x37));
            let text_range = TEXT_MAP_BASE..text_end.next_multiple_of(PAGE_SIZE_4K);
            let data_to = data_end.next_multiple_of(PAGE_SIZE_4K).min(bss_end.max(data_end));
            let by_ranges = |at: usize| {
                if text_range.contains(&at) {
                    Some(SegKind::Text)
                } else if a.data_va <= at && at < data_to {
                    Some(SegKind::Data)
                } else if data_end <= at && at < bss_end {
                    Some(SegKind::Bss)
                } else {
                    None
                }
            };
            for at in ats {
                assert_eq!(
                    s.classify(at),
                    by_ranges(at),
                    "text {text:#x} data {data:#x} bss {bss:#x}, va {at:#x}"
                );
                assert_eq!(
                    s.image.classify(at, &s.heap).map(as_seg_kind),
                    by_ranges(at),
                    "the table's own word, va {at:#x}"
                );
            }
        }
    }

    /// What the table says each page reads is what the image paths read
    /// for it today: the text's file offset from the mapping base (the
    /// fault path), the data's from its own base to its byte-exact end
    /// (the eager map).
    #[test]
    fn the_tables_pages_read_what_the_image_paths_read() {
        for (text, data, bss) in
            [(0x1234u32, 0x1800u32, 0x1000u32), (0x1000, 0x800, 0x40), (0x8001, 0, 0x2000)]
        {
            let h = aout_header(R_MAGIC_AARCH64, text, data, bss, 0x40, INITTEXT as u64);
            let a = parse_aout(&h).expect("the header parses");
            let file_len = HDR_SIZE as u64 + a.text + a.data + a.syms;
            let s = aout_segments(&a, file_len, Vec::new()).expect("the table stands");
            let data_file_base = HDR_SIZE as u64 + a.text;
            let data_end = a.data_va + a.data as usize;

            let text_content_end = TEXT_MAP_BASE + data_file_base as usize;
            let mut page = TEXT_MAP_BASE;
            while page < text_content_end.next_multiple_of(PAGE_SIZE_4K) {
                let info = s.image.page(page).expect("a text page");
                assert_eq!(info.kind, ImageKind::Exec, "text page {page:#x}");
                let len = (text_content_end - page).min(PAGE_SIZE_4K);
                assert_eq!(
                    info.read,
                    PageRead { into: 0, file_off: (page - TEXT_MAP_BASE) as u64, len }
                );
                // A text page is one page of the image, from its first byte.
                let file_page = (page - TEXT_MAP_BASE) / PAGE_SIZE_4K;
                assert_eq!(info.read.file_page(), Some(file_page as u32));
                page += PAGE_SIZE_4K;
            }
            assert_eq!(s.image.page(page), None, "no text page past the text");

            let mut page = a.data_va;
            while page < data_end {
                let info = s.image.page(page).expect("a data page");
                assert_eq!(info.kind, ImageKind::Data, "data page {page:#x}");
                let len = (data_end - page).min(PAGE_SIZE_4K);
                assert_eq!(
                    info.read,
                    PageRead { into: 0, file_off: (page - a.data_va) as u64 + data_file_base, len }
                );
                page += PAGE_SIZE_4K;
            }
        }
    }

    /// What exec maps eagerly is the table's to say — every
    /// private page in address order, with the bytes each reads: a
    /// writable load beginning in a read-only load's last page (the page
    /// reads both loads' bytes, one run of the image), the zero tail
    /// after its file bytes, a second load whose file bytes end inside a
    /// page, the heap's pages — and no page of a read-only load's, nor
    /// the page a writable load shares with a read-only one above it,
    /// which is the fault path's.
    #[test]
    fn the_eager_pages_are_the_tables_private_pages() {
        let base = 0x1000_0000usize;
        let h = aout_header(R_MAGIC_AARCH64, 0x1000, 0x100, 0x100, 0, INITTEXT as u64);
        let a = parse_aout(&h).expect("the header parses");
        let mut s =
            aout_segments(&a, HDR_SIZE as u64 + 0x1100, Vec::new()).expect("the table stands");
        let load = |va: usize, mem_len: usize, file_off: usize, file_len: usize, write: bool| {
            port::image::ImageSeg { va, mem_len, file_off, file_len, exec: va == base, write }
        };
        s.image = port::image::Image::new(
            &[
                load(base, 0x800, 0, 0x800, false),
                load(base + 0x1000, 0x4a0, 0x1000, 0x4a0, false),
                load(base + 0x14a0, 0xd00, 0x14a0, 0xb60, true),
                load(base + 0x4000, 0x1a00, 0x3000, 0x180, true),
                load(base + 0x7000, 0x4a0, 0x5000, 0x4a0, true),
                load(base + 0x74a0, 0x460, 0x54a0, 0x460, false),
            ],
            base,
            0x6000,
            usize::MAX,
        )
        .unwrap();
        s.heap = VirtRange::with_end(base + 0x6000, base + 0x6100);
        let pages: Vec<(usize, EagerPage)> = eager_pages(&s).collect();
        assert_eq!(
            pages,
            vec![
                (
                    base + 0x1000,
                    EagerPage::Data(PageRead { into: 0, file_off: 0x1000, len: 0x1000 })
                ),
                (base + 0x2000, EagerPage::Zeros),
                (
                    base + 0x4000,
                    EagerPage::Data(PageRead { into: 0, file_off: 0x3000, len: 0x180 })
                ),
                (base + 0x5000, EagerPage::Zeros),
                (base + 0x6000, EagerPage::Zeros),
            ]
        );
    }

    /// For an a.out the eager pages are what exec always
    /// mapped — the data range's pages to its page-rounded end, each with
    /// the file bytes it holds, then the bss range's to its page-rounded
    /// end — for the shapes the classify pin reads.
    #[test]
    fn an_aouts_eager_pages_are_its_data_and_bss_pages() {
        for (text, data, bss) in [
            (0x1000u32, 0x100u32, 0x80u32),
            (0x1234, 0x1800, 0x1000),
            (0x1000, 0, 0),
            (0x1000, 0, 0x8000),
            (0x1000, 0x800, 0),
            (0x1000, 0x800, 0x100),
            (0x1fffd8, 0x1234, 0x100),
            (0x8000, 0x1000, 0x1000),
            (0x8001, 0x2001, 0x2001),
        ] {
            let h = aout_header(R_MAGIC_AARCH64, text, data, bss, 0, INITTEXT as u64);
            let a = parse_aout(&h).expect("the header parses");
            let file_len = HDR_SIZE as u64 + a.text + a.data;
            let s = aout_segments(&a, file_len, Vec::new()).expect("the table stands");
            let data_end = a.data_va + a.data as usize;
            let bss_end = data_end + a.bss as usize;
            let mut want: Vec<(usize, EagerPage)> = Vec::new();
            let mut page = a.data_va;
            while page < data_end.next_multiple_of(PAGE_SIZE_4K) {
                let clamp = data_end.saturating_sub(page).min(PAGE_SIZE_4K);
                want.push((
                    page,
                    EagerPage::Data(PageRead {
                        into: 0,
                        file_off: HDR_SIZE as u64 + a.text + (page - a.data_va) as u64,
                        len: clamp,
                    }),
                ));
                page += PAGE_SIZE_4K;
            }
            while page < bss_end.next_multiple_of(PAGE_SIZE_4K) {
                want.push((page, EagerPage::Zeros));
                page += PAGE_SIZE_4K;
            }
            assert_eq!(
                eager_pages(&s).collect::<Vec<_>>(),
                want,
                "text {text:#x} data {data:#x} bss {bss:#x}"
            );
        }
    }

    /// A static ELF64's bytes, as lld links one for r9's own programs: the
    /// header and its table in a read-only load of their own, the text,
    /// the rodata on its own page, and the data with a zero tail.  The
    /// loads' bytes are where their headers say (zeros here: the reader
    /// reads none of them).
    fn elf(etype: u16, machine: u16) -> Vec<u8> {
        // type, flags, offset, vaddr, filesz, memsz: what a program
        // header's first 56 bytes hold besides p_align and p_paddr.
        let phdrs: [(u32, u32, u64, u64, u64, u64); 5] = [
            (6, 4, 0x40, 0x20_0040, 5 * 56, 5 * 56),  // PT_PHDR
            (1, 4, 0, 0x20_0000, 0x1000, 0x1000),     // r:   the header and its table
            (1, 5, 0x1000, 0x20_1000, 0x800, 0x800),  // r-x: the text
            (1, 4, 0x2000, 0x30_0000, 0x400, 0x400),  // r:   the rodata
            (1, 6, 0x3000, 0x40_0000, 0x800, 0x1800), // rw:  the data, and its zero tail
        ];
        let mut file = alloc::vec![0u8; 0x3800];
        file[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        file[0x10..0x12].copy_from_slice(&etype.to_le_bytes());
        file[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
        file[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
        file[0x18..0x20].copy_from_slice(&0x20_1000u64.to_le_bytes());
        file[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        file[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        file[0x38..0x3a].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for (i, (ty, flags, offset, vaddr, filesz, memsz)) in phdrs.iter().enumerate() {
            let at = 0x40 + i * 56;
            file[at..at + 4].copy_from_slice(&ty.to_le_bytes());
            file[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            file[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
            file[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            file[at + 32..at + 40].copy_from_slice(&filesz.to_le_bytes());
            file[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
        }
        file
    }

    /// An exec tells an ELF64 by its magic and reads its
    /// program headers into the table — the header's own load, the text,
    /// the rodata and the data each a segment with exactly its flags —
    /// and gives it an empty heap at the page after the image.  What it
    /// maps eagerly is the data's page with its bytes and the zero
    /// tail's, and none of the read-only loads'.
    #[test]
    fn a_static_elf_executable_reads_as_its_own_image_with_an_empty_heap() {
        use crate::proc::ByteBacking;
        use alloc::sync::Arc;

        let file = elf(2, 183);
        let loaded =
            read_image(&ByteBacking::Mnt { file: Arc::new(file) }).expect("the image reads");
        assert_eq!(loaded.image.entry(), 0x20_1000);
        assert_eq!(
            loaded.image.segs(),
            &[
                port::image::ImageSeg {
                    va: 0x20_0000,
                    mem_len: 0x1000,
                    file_off: 0,
                    file_len: 0x1000,
                    exec: false,
                    write: false,
                },
                port::image::ImageSeg {
                    va: 0x20_1000,
                    mem_len: 0x800,
                    file_off: 0x1000,
                    file_len: 0x800,
                    exec: true,
                    write: false,
                },
                port::image::ImageSeg {
                    va: 0x30_0000,
                    mem_len: 0x400,
                    file_off: 0x2000,
                    file_len: 0x400,
                    exec: false,
                    write: false,
                },
                port::image::ImageSeg {
                    va: 0x40_0000,
                    mem_len: 0x1800,
                    file_off: 0x3000,
                    file_len: 0x800,
                    exec: false,
                    write: true,
                },
            ]
        );
        // The heap is empty at the page after the image: the break stands
        // there until it moves.
        assert_eq!(loaded.heap, VirtRange::with_end(0x40_2000, 0x40_2000));
        let s = segments_for(loaded, Vec::new());
        assert_eq!(s.classify(0x20_0000), Some(SegKind::Rodata), "the header's own page");
        assert_eq!(s.classify(0x20_1000), Some(SegKind::Text));
        assert_eq!(s.classify(0x30_0000), Some(SegKind::Rodata));
        assert_eq!(s.classify(0x40_0000), Some(SegKind::Data));
        assert_eq!(s.classify(0x40_1000), Some(SegKind::Bss));
        assert_eq!(s.classify(0x40_17ff), Some(SegKind::Bss));
        assert_eq!(s.classify(0x40_1800), None, "the rest of the writable load's last page");
        assert_eq!(s.classify(0x40_2000), None, "the heap is nobody's until a break moves it");
        assert!(s.image.is_exec(0x20_1000));
        assert!(!s.image.is_exec(0x20_0000), "the header's page does not execute");
        assert_eq!(
            s.image_ranges().len(),
            4 + 3,
            "four loads, the heap, the stack window and the Tos"
        );
        assert_eq!(
            eager_pages(&s).collect::<Vec<_>>(),
            vec![
                (0x40_0000, EagerPage::Data(PageRead { into: 0, file_off: 0x3000, len: 0x800 })),
                (0x40_1000, EagerPage::Zeros),
            ]
        );
    }

    /// What r9 does not run is refused by name, through the
    /// same sniff an exec makes — the kinds of ELF64, the program headers
    /// it cannot honour, and the loads the table cannot map.
    #[test]
    fn the_elf_refusals_come_through_the_sniff_by_name() {
        use crate::proc::ByteBacking;
        use alloc::sync::Arc;

        let err = |file: Vec<u8>| {
            read_image(&ByteBacking::Mnt { file: Arc::new(file) }).map(|_| ()).unwrap_err()
        };
        // The kinds of ELF64, and the machine.
        assert_eq!(err(elf(3, 183)), "exec: a position-independent executable (ET_DYN)");
        assert_eq!(err(elf(1, 183)), "exec: not an executable");
        assert_eq!(err(elf(2, 62)), "exec: an ELF64 for another machine");
        // A header the image does not whole hold.
        let short = elf(2, 183)[..63].to_vec();
        assert_eq!(err(short), "exec: short ELF64 header");
        // A program header r9 cannot honour: the table's own entry made
        // a thread-local one.
        let mut file = elf(2, 183);
        file[0x40..0x44].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(err(file), "exec: the image has thread-local storage (PT_TLS)");
        // A page both writable and executable: the data load given X.
        let mut file = elf(2, 183);
        file[0x40 + 4 * 56 + 4..0x40 + 4 * 56 + 8].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(err(file), "exec: segment is writable and executable");
        // A load at the ceiling: the rodata placed at USTOP.
        let mut file = elf(2, 183);
        let at = 0x40 + 3 * 56 + 16;
        file[at..at + 8].copy_from_slice(&(USTOP as u64).to_le_bytes());
        assert_eq!(err(file), "exec: image exceeds USTOP");
        // A table the image cuts off, and a body that ends before a load's
        // bytes do.
        let cut = elf(2, 183)[..0x40 + 5 * 56 - 1].to_vec();
        assert_eq!(err(cut), "exec: truncated binary");
        let cut = elf(2, 183)[..0x3300].to_vec();
        assert_eq!(err(cut), "exec: truncated binary");
        // More loads than a table holds: seventeen of one page each.
        let mut file = alloc::vec![0u8; 0x40 + 17 * 56];
        file[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        file[0x10..0x12].copy_from_slice(&2u16.to_le_bytes());
        file[0x12..0x14].copy_from_slice(&183u16.to_le_bytes());
        file[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
        file[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        file[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        file[0x38..0x3a].copy_from_slice(&17u16.to_le_bytes());
        for i in 0..17 {
            let at = 0x40 + i * 56;
            file[at..at + 8].copy_from_slice(&[1, 0, 0, 0, 5, 0, 0, 0]);
            let vaddr = (0x20_0000 + i * 0x2000) as u64;
            file[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            file[at + 32..at + 40].copy_from_slice(&0x1000u64.to_le_bytes());
            file[at + 40..at + 48].copy_from_slice(&0x1000u64.to_le_bytes());
        }
        assert_eq!(err(file), "exec: too many loadable segments");
    }

    /// The sniff's other arm: what is not an ELF reads as an a.out, to
    /// the same table and the same heap the a.out builder has always
    /// made.
    #[test]
    fn an_aout_binary_still_reads_as_an_aout() {
        use crate::proc::ByteBacking;
        use alloc::sync::Arc;

        let h = aout_header(R_MAGIC_AARCH64, 0x1000, 0x100, 0x80, 0, INITTEXT as u64);
        let mut file = h.to_vec();
        file.extend(core::iter::repeat_n(0u8, 0x1100));
        let a = parse_aout(&h).expect("the header parses");
        let want = aout_segments(&a, file.len() as u64, Vec::new()).expect("the table stands");
        let loaded =
            read_image(&ByteBacking::Mnt { file: Arc::new(file) }).expect("the image reads");
        assert_eq!(loaded.image, want.image);
        assert_eq!(loaded.heap, want.heap);
    }
}
