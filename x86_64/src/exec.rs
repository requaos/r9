//! Plan 9 a.out loader (amd64) + exec image policy: parse and validate
//! the big-endian header, compute the segment map (the 6l-derived
//! constants), and seed the forkret-shaped 184-byte Ureg on the proc's
//! kernel stack for the touser/SYSRETQ handoff.
//!
//! Eager-vs-demand mapping policy (MEM-14/D-16): text, data and bss are
//! DEMAND-loaded at first touch by the ring-3 `#PF` pager (`fault.rs`).
//! Only the top-of-stack seed page, the deeper eager stack and the Tos
//! slot are mapped at install — the first instruction needs its initial
//! [argc][argv] block resident — and the one Tos field the kernel writes,
//! `cyclefreq`, is written there (plan 09-04).  A cold text/data/bss page faults into the
//! kernel, which fills it from the proc's byte source (or zeroes it) and
//! retries the faulting instruction.
//!
//! exec_into is the first-exec path (the exec bootstrap, 14-05);
//! exec_replace is the EXEC syscall's replace-the-running-image path
//! (parse first, free second, seed third, then rewrite the live Ureg in
//! place — a validation failure returns -1/errstr with the old image
//! intact).  The mapping-carrying bodies of that split (install_image /
//! map_text_eager / map_data_bss_eager / seed_user_pages, and
//! read_aout's backing-length check) are 14-04's proc-port half,
//! landed here against proc's PML4 walk.
//!
//! The segment constants are the 6l-derived set (sys/src/cmd/6l/obj.c
//! HEADTYPE 2 defaults: HEADR 40, INITTEXT 0x200000+HEADR, INITRND
//! 0x200000) — published as amd64/ABI.md's stack-top policy section.

use alloc::sync::Arc;
use alloc::vec::Vec;
use port::mem::{PAGE_SIZE_4K, VirtRange};
use port::Result;

use crate::dat::Ureg;
use crate::proc::{phys_ptr_mut, ByteBacking, ByteSource, Proc, ProcState, SegKind, Segments};
use crate::usermem::UserAddressSpace;

/// Harvey sizeof(Tos) on amd64 (sys/include/tos.h: the same 88 bytes —
/// identical pointer/long sizes) — the Tos page is mapped zeroed, and one
/// field of it is written at exec (below).
const TOS_SIZE: usize = 88;
/// `tos->cyclefreq`'s offset in Tos: after the 40-byte `prof` struct.
/// The ONE field the kernel writes (plan 09-04): the TSC rate the timer
/// measured, so a program's cycle counts need no calibration of their
/// own; zero when the calibration failed (the header's "0 otherwise").
/// Every other field stays as the page was mapped — zero: pid, the
/// cycle counters, the scratch words (the last eight bytes of the page
/// are r9's own, for thread-private storage — Phase 9's D-03).
const TOS_CYCLEFREQ: usize = 40;

/// 14-06: the eagerly-mapped stack depth at exec — the no-pager era's
/// stand-in for the aarch64 demand-paged stack: the chain's boot(8)
/// already ran ~8.6 KiB deep, and rc's parser recursion goes deeper;
/// the 16 MiB USTKSIZE policy bound stays the ceiling, the pager is the
/// follow-up.  14-08 grew it 32→64 pages (128→256 KiB): the tier-1
/// sweep's cmp ran `uchar buf1[65536], buf2[65536]` locals — a frame
/// 392 bytes PAST the 32-page seed faulted at USTKTOP-0x10188 (vector
/// 14, the sweep's only stack-class T1-FAIL); 64 pages gives the
/// deepest current consumer 2x headroom.
const STACK_EAGER_PAGES: usize = 64;
/// The bytes an exec's arguments may take: each string with its NUL and
/// its 8-byte slot in the [argc][argv…]…[nil] array.  The arguments are
/// seeded at the top of the eager stack, under the Tos page, so the
/// bound is that stack without its top page.  Until 2026-11-28 an exec
/// took at most 32 arguments of 128 bytes and the seed had to fit one
/// page; the owner's systems expect paths beyond 2048 characters
/// (.planning/SCALE-AUDIT.md), so the bound is on bytes.
pub(crate) const EXEC_ARGS_BYTES: usize = (STACK_EAGER_PAGES - 1) * PAGE_SIZE_4K;

/// The lowest address the eager stack reaches: the floor of the initial
/// frame.
const fn stack_floor() -> usize {
    USTACKTOP - STACK_EAGER_PAGES * PAGE_SIZE_4K
}

/// Where the argument strings end: the top of the page UNDER the Tos
/// page.  The Tos page is a process's own for good — its thread-local
/// pointer stands above the struct (Phase 9's D-03) — and an
/// `rfork(RFSTACK)` shares every other page of the stack segment with
/// the child (plan 09-16), so no frame of the program's may live on it:
/// a thread that borrowed a local of `main`'s frame reads the spawner's
/// bytes, not a copy made at the fork.  Until plan 09-16 the strings
/// began under the Tos struct, 96 bytes below the page top, and the
/// first frames stood in the Tos page with them.
const fn seed_args_va() -> usize {
    USTACKTOP - PAGE_SIZE_4K
}

/// The #! (hash-bang) line bound — the donor's MIN(sizeof(Exec), hdrsz)
/// (sysproc.c:293): sizeof(Exec) is 32 on the 8-u32 Exec shape, so the
/// interpreter line INCLUDING its newline must close within 32 bytes of
/// the file head.
const SHEBANG_LINE_BOUND: usize = 32;

/// The recursion cap (19-03, CPU-01): the donor allows exactly ONE #!
/// hop implicitly (the post-#! magic check rejects a script
/// interpreter), made explicit per the plan — a #! interpreter that is
/// itself a #! script recurses through the same path at most twice; a
/// third expansion is a loud reject.
const MAX_SHEBANG_DEPTH: usize = 2;

/// The #! pre-pass's result (the pure half of the donor algorithm of
/// record, sysproc.c:282-324).
#[derive(Debug, PartialEq)]
pub(crate) struct ShebangExec {
    /// progarg[0] BEFORE its substitution — the interpreter file to
    /// open in place of the script (T-19-05: resolved by normal namec,
    /// no extra path handling).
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
/// the pre-pass.  `head` carries the first `n` bytes read from the
/// file (the donor's hdrsz — NOT required to reach the 40-byte a.out
/// header: a service script is typically ~15 bytes); `file` is the
/// path the caller exec'd (donor `file`), `elem` its final element
/// (donor `elem`, from the original namec), `caller_args` the exec'd
/// call's argv.  Returns Ok(None) for a non-#! file (the plain a.out
/// path proceeds byte-identically), Ok(Some(..)) for a script, Err for
/// the donor's Ebadexec-class rejects.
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
    // 446-447 — "argv[0] gets validated even though it will be thrown
    // away if this is a shell script"): listen's blind execl of a
    // service file becomes the interpreter with -R, the trailing
    // service/proto/dir args after the script path.
    for a in caller_args.iter().skip(1) {
        argv.push(a.to_vec());
    }
    // The donor's tokenize silently drops tokens past nelem(progarg)=17;
    // the 19-03 plan pins the LOUD shape instead (T-19-05's token cap) —
    // never a silent truncation.  The bound is on bytes now and lives in
    // check_seed_fit, the same one for both halves of the exec path.
    Ok(Some(ShebangExec { interpreter: tokens[0].to_vec(), argv }))
}

/// The EXEC syscall's full entry (19-03, CPU-01): the #! pre-pass in
/// front of exec_replace.  After the header read and BEFORE parse_aout's
/// magic check, a file whose first two bytes are hash-bang re-execs the
/// interpreter: the #! line's tokens become the leading argv (argv[0]
/// substituted by `elem`), the script path lands after them, the
/// caller's argv follows — then the interpreter's header is read and
/// parsed in place of the script's (the donor "read a new header from
/// the file indicated by the #!").  `resolve` is the syscall layer's
/// namespace half (namec + OEXEC open + backing); `name` (the original
/// file's leaf) stays the proc's name across every hop (donor: elem is
/// taken once, before the #! branch, and `up->text = elem`).
/// The interpreter-resolution seam passed to [`exec_with_shebang`].
pub type ShebangResolve<'a, E> =
    &'a mut dyn FnMut(&mut Proc, &[u8]) -> core::result::Result<ByteBacking, E>;

pub fn exec_with_shebang<E: From<&'static str>>(
    proc: &mut Proc,
    backing: ByteBacking,
    file: &[u8],
    name: &str,
    args: &[&[u8]],
    frame: &mut Ureg,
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

/// Read + parse + validate the 40-byte a.out header through the byte
/// backing's window — byte-granular (no page-alignment assumptions on
/// file offsets).  Runs BEFORE any mapping or freeing in both exec
/// paths — an invalid image is a loud Err with everything intact.
fn read_aout(backing: &ByteBacking) -> Result<AoutHeader> {
    let mut hdr = [0u8; HDR_SIZE];
    let n = backing.read_at(0, &mut hdr)?;
    if n < HDR_SIZE {
        return Err("exec: short read of a.out header");
    }
    let h = parse_aout(&hdr)?;
    // The header's declared segment sizes must FIT the backing's
    // length — a truncated binary otherwise execs "successfully" and
    // the missing tail executes as zeros (the donor fails the exec on
    // a short segment read; r9 fails it up front).  syms ride the
    // image's length semantics even though exec never pages them in.
    // (The sum cannot overflow: four u32-derived u64s + 40.)
    let declared = HDR_SIZE as u64 + h.text + h.data + h.syms;
    if declared > backing.file_len() {
        return Err("exec: truncated binary");
    }
    Ok(h)
}

/// What a binary's header states before anything is mapped (plan 09-18):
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
        let header = port::elf::parse_header(head, port::elf::Machine::X86_64)?;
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
pub(crate) fn read_sealed_mnt_backing(c: &port::dat::Chan, cap: usize) -> Result<ByteBacking> {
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
                    sealed.push((va, info.read.file_off));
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
    let mut file_len_hint = None;
    for (va, file_off) in sealed {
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
            ),
        );
        let staged = port::devmnt::read_sealed_pages(c, file_off, 1, Arc::clone(&pager))?;
        if staged.pages != 1 || staged.data_len() == 0 {
            return Err("exec: a sealed text page did not stage");
        }
        let end = file_off + staged.data_len() as u64;
        if (staged.data_len() as usize) < PAGE_SIZE_4K {
            file_len_hint = Some(end);
        }
        holes.push((file_off, end));
        pages.push(port::pager_bridge::SealedImagePage { va, pager, mount_id });
    }
    holes.sort_unstable();

    let mut file = port::devmnt::read_all_except_quiet(c, cap, &holes)?;
    if let Some(len) = file_len_hint
        && file.len() as u64 > len
    {
        file.truncate(len as usize);
    }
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
    port::println!("mesh: bulkpage exec staged mount={} pages={}", mount_id, pages.len());
    if let Some(mnt) = mnt
        && let Err(msg) = mnt.pump_rekey()
    {
        port::println!("mesh: bulkpage exec rekey deferred: {msg}");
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
    let header = port::elf::parse_header(&head, port::elf::Machine::X86_64)?;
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
fn segments_for(loaded: Loaded, attached: Vec<port::attach::AttachedSeg>) -> Segments {
    let stack = VirtRange::with_end(USTACKTOP - USTKSIZE, USTACKTOP);
    let tos = VirtRange::with_end(USTACKTOP - 2 * PAGE_SIZE_4K, USTACKTOP - PAGE_SIZE_4K);
    Segments { image: loaded.image, heap: loaded.heap, stack, tos, attached }
}

/// The segment map an a.out header states alone — what the tests build.
fn aout_segments(
    aout: &AoutHeader,
    file_len: u64,
    attached: Vec<port::attach::AttachedSeg>,
) -> Result<Segments> {
    Ok(segments_for(aout_loaded(aout, file_len)?, attached))
}

/// Record the segment map + the demand-page byte source + the proc
/// name, then seed the eager stack-side pages.  Shared by first-exec
/// (exec_into) and image replacement (exec_replace); returns (user_sp,
/// tos_va).  `segments` carries the list of attached segments the new
/// image leaves in place — empty for a first exec, the survivors of
/// exec's division for a replacement (plan 09-05).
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
    // Record the argv for devproc's /proc/N/args — install_image is
    // shared by both exec paths, so EVERY exec records.
    proc.record_argv(args);

    // MEM-16: a new exec generation, mixed into untouched-data cache
    // keys so a new image never aliases its predecessor's cached frames.
    proc.exec_gen = proc.exec_gen.wrapping_add(1);

    // MEM-14/D-16: text, data and bss are DEMAND-loaded at first touch by
    // the ring-3 `#PF` pager in `fault.rs`.  Only the byte source is
    // recorded here; the two seed stack pages below stay eager (they hold
    // the initial [argc][argv] block the first instruction needs).
    proc.text_source = Some(source);

    // SEED: the eager stack-side pages — the top-of-stack page, the
    // Tos's own, and the seed page under it (the arguments, from its
    // top down: `seed_args_va`) with the deeper eager stack below
    // (14-06).
    let seeded = seed_user_pages(proc, args);
    if seeded.is_ok() {
        // Every exec starts with the FPU/SSE/AVX at the default state
        // (the donor's fpstate=FPinit equivalent: FCW 0x037F, MXCSR
        // 0x1F80, every x87/MMX/XMM register zero, and — MEM-18 —
        // xstate_bv = 0 so XRSTOR64 zeroes ymm0..15 too) — the saved
        // copy, plus the live registers when this proc owns them
        // (exec_replace: the exec'ing proc is on the CPU); a proc built
        // by exec_into is not yet installed and gets it at install
        // (fpu.rs).
        crate::fpu::replace(&mut proc.fpsave, &crate::fpu::FpState::DEFAULT);
    }
    seeded
}

/// The Tos struct's 16-aligned base at the very top of the seed page
/// (USTACKTOP - TOS_SIZE rounded down — 96 bytes below the page top
/// for the 88-byte struct).
const fn seed_tos_va() -> usize {
    (USTACKTOP - TOS_SIZE) & !0xf
}

/// The pre-free seed-fit check: mirrors seed_user_pages's arithmetic
/// so exec_replace never fails for ARG-SHAPE reasons after the old
/// image is freed (post-free ALLOCATION failures kill via the exit
/// tail).
fn check_seed_fit(args: &[&[u8]]) -> Result<()> {
    let strings: usize = args.iter().map(|a| a.len() + 1).sum();
    // The seed's EXACT arithmetic (14-REVIEW CR-01): the strings grow
    // down from seed_args_va (the foot of the Tos page) through the
    // eager stack pages, then the [argc][argv…]…[nil] array loses up to
    // 15 bytes to the !0xf alignment before its 8*(argc+2) bytes must fit
    // below them.  Nothing is left to a count.
    let usable = seed_args_va() - stack_floor();
    match usable.checked_sub(strings).map(|room| room & !0xf) {
        Some(aligned) if 8 * (args.len() + 2) <= aligned => Ok(()),
        _ => Err("exec: args overflow the initial stack"),
    }
}

/// Map the two eager exec pages and write the initial stack frame
/// ([argc][argv0]…[nil] + arg strings) through the eager stack pages' kernel
/// alias (direct physical writes — the correct edit path for any table
/// state).  Returns (user_sp, tos_va).  The argv block is
/// ORDER-STABLE: the pointer array walks the args in argument order
/// and the strings copy byte-verbatim (the plan's ordering edge).
fn seed_user_pages(proc: &mut Proc, args: &[&[u8]]) -> Result<(usize, usize)> {
    let stack_va = USTACKTOP - PAGE_SIZE_4K;
    proc.map_user_page(stack_va, SegKind::Stack)?;
    // 14-06: the deeper stack, EAGERLY — the chain's boot(8) ran ~8.6 KiB
    // deep and faulted one page past the old two seed pages (the
    // no-pager limit the chain gate surfaced).  Same eager policy as
    // the text mapping; the demand pager remains the follow-up.  The
    // range covers the old tos page's slot (the Tos struct itself now
    // lives in the TOP seed page — the donor placement — so a
    // downward-growing stack can never overwrite it).
    let mut va = USTACKTOP - 2 * PAGE_SIZE_4K;
    while va >= USTACKTOP - STACK_EAGER_PAGES * PAGE_SIZE_4K {
        proc.map_user_page(va, SegKind::Stack)?;
        va -= PAGE_SIZE_4K;
    }

    // Tos sits 16-aligned at the very top of the seed page — the 9k
    // donor's placement (sysexec: `stack = TSTKTOP-sizeof(Tos)`), NOT
    // below the seed pages: the stack grows DOWN, so at the top only
    // the struct's 88 bytes ever sit above the arg block.  The page is
    // zeroed; of Tos the kernel writes one field, cyclefreq (plan 09-04),
    // and no other: libc's plock reads tos->pid and tolerates zero
    // (getpid reads #c/pid), its profiler scales by cyclefreq when it is
    // non-zero and not otherwise.
    let tos_va = seed_tos_va();
    let cyclefreq = crate::platform::q35::timer::tsc_hz().unwrap_or(0);
    write_stack_bytes(proc, tos_va + TOS_CYCLEFREQ, &cyclefreq.to_le_bytes())?;

    // Write [argc][argv0]…[nil] + strings through the pages' kernel
    // aliases.  Layout ascending from user_sp (the execregs contract —
    // libc main9.s/_callmain consumes exactly this): user_sp+0: argc;
    // then the argv pointers; then nil; strings packed top-down above,
    // in argument order, from the foot of the Tos page down through as
    // many eager stack pages as they take.  The stack grows on below the
    // pointer array, so the arguments cost the image nothing but the
    // eager pages — and nothing of the program's, the arguments and its
    // first frames alike, stands in the Tos page (`seed_args_va`).
    let floor = stack_floor();
    let mut cursor = seed_args_va(); // the Tos page's foot caps the args
    let mut arg_ptrs = Vec::with_capacity(args.len());
    for arg in args {
        if cursor - arg.len() - 1 < floor {
            return Err("exec: args overflow the initial stack");
        }
        cursor -= arg.len() + 1;
        write_stack_bytes(proc, cursor, arg)?;
        write_stack_bytes(proc, cursor + arg.len(), &[0])?;
        arg_ptrs.push(cursor);
    }
    cursor &= !0xf; // align the pointer array
    let argc = args.len();
    let slots = argc + 2; // argc slot + argv pointers + nil terminator
    if 8 * slots > cursor - floor {
        return Err("exec: args overflow the initial stack");
    }
    cursor -= 8 * slots;
    let mut block = Vec::with_capacity(8 * slots);
    block.extend_from_slice(&(argc as u64).to_le_bytes());
    for p in &arg_ptrs {
        block.extend_from_slice(&(*p as u64).to_le_bytes());
    }
    block.extend_from_slice(&0u64.to_le_bytes());
    write_stack_bytes(proc, cursor, &block)?;
    Ok((cursor, tos_va))
}

/// Write `bytes` to the proc's stack at `va`, across page boundaries.
/// Every page of the span must already be mapped (the seed writes only
/// into the eager stack); the write goes through each page's kernel
/// alias, which is right for a table that is not the active one.
fn write_stack_bytes(proc: &Proc, va: usize, bytes: &[u8]) -> Result<()> {
    let mut done = 0usize;
    while done < bytes.len() {
        let at = va + done;
        let page = at & !(PAGE_SIZE_4K - 1);
        let Some(pa) = proc.resident_phys(page) else {
            return Err("exec: stack seed page missing");
        };
        let n = (PAGE_SIZE_4K - (at - page)).min(bytes.len() - done);
        // SAFETY: phys_ptr_mut(pa) is the page's kernel alias and
        // (at - page) + n <= PAGE_SIZE_4K, so the n bytes written lie
        // inside that one mapped stack page; the source is an owned
        // kernel slice and the two never overlap (the page is the
        // proc's, the slice the caller's).
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(done),
                phys_ptr_mut(pa).add(at - page),
                n,
            );
        }
        done += n;
    }
    Ok(())
}

/// First exec (the 14-05 exec_bootstrap path): parse the binary's
/// header through the paqfs window, record segments + the byte source,
/// map text/data/bss eagerly, seed the two eager pages + the
/// forkret-shaped Ureg on the proc's kernel stack, and leave the proc
/// Ready.
pub fn exec_into(
    proc: &mut Proc,
    image: &'static [u8],
    bin: &port::paqfs::PaqDir,
    name: &str,
    args: &[&[u8]],
) -> Result<()> {
    let backing = ByteBacking::Paq { dir: bin.clone(), image };
    let loaded = read_image(&backing)?;
    let entry = loaded.image.entry() as u64;
    let segments = segments_for(loaded, Vec::new());
    let source = ByteSource::new(backing);
    let (user_sp, tos_va) = install_image(proc, source, name, args, segments)?;

    // The forkret-shaped 184-byte Ureg at kstack_top-184 (through the
    // top kstack page's kernel alias — the correct edit path from the
    // bootstrap's table context): ax = tos (the exec-return contract
    // main9's `MOVQ AX, _tos` consumes), sp = the seeded
    // user stack, pc = entry — the resume tail SYSRETQs into ring 3
    // from exactly this frame.
    let frame = proc.seed_frame(entry, user_sp as u64, tos_va as u64);
    proc.frame = frame;
    proc.state = ProcState::Ready;
    // SMP-11: the frame-seeded proc is now schedulable — enter it into
    // the run queues (Ready ⟺ enqueued; an idle CPU is IPI'd).  The
    // bootstrap first proc's entry goes stale when activate_first makes
    // it Running directly (pick_next skips non-Ready entries); every
    // other consumer (the churn driver's exec'd children, rfork-free
    // constructions) is picked off the queue.
    crate::proc::enqueue_ready(proc.pid);
    Ok(())
}

/// EXEC behind a running process (Plan 9 sysexec semantics): REPLACE
/// the caller's image with the binary carried by `backing` (the
/// byte-source abstraction — devroot's paqfs image entry, or a devmnt
/// binary's staged whole-file buffer).
///
/// Ordering: PARSE the new image's a.out first (plus every other
/// fallible pre-check), FREE the old mappings second, SEED third — so
/// a validation failure returns -1/errstr with the old image intact,
/// and the live-frame rewrite happens only after a fully seeded new
/// image.  On success the caller's Ureg is rewritten in place (ax =
/// tos — the dispatch result writeback lands exec_replace's return —
/// sp = the new seed stack, pc = the new entry) and the dispatch
/// return SYSRETQs into the new image — success never returns to the
/// old image (donor exec semantics).  The proc keeps its pid, kstack,
/// PML4, and fd table (fds survive exec, Plan 9 convention).
///
/// seed_user_pages's page allocations remain fallible AFTER the free:
/// a post-free failure cannot return -1 — the frame's pc/sp name freed
/// text pages — so it kills the process loudly via the exit tail, not
/// a limping return into a half-installed segment map.
///
/// Returns the new tos_va: the handler passes it up so dispatch's
/// `frame.ax = result` writeback lands alongside the seeded bp.
/// The donor sysexec close-on-exec sweep: take every cexec-marked fd
/// out of the table and close-dispatch it OUTSIDE the group lock (the
/// fdgrp leaf-lock rule).  A shared fd group (rfork without RFFDG)
/// closes the slots for every sharer — the donor's fdclose mutates
/// up->fgrp the same way.  (pub(crate) for syscall.rs's create host
/// test, which runs the real sweep after a CREATE.)
pub(crate) fn close_on_exec_fds(proc: &mut Proc) {
    let node = port::mcslock::LockNode::new();
    let taken = proc.fd_group.lock(&node).take_cexec();
    for c in taken {
        port::namec::close_chan(&c);
    }
}

pub fn exec_replace(
    proc: &mut Proc,
    backing: ByteBacking,
    name: &str,
    args: &[&[u8]],
    frame: &mut Ureg,
) -> Result<u64> {
    // PARSE first.
    let loaded = read_image(&backing)?;
    let sealed_pages = backing.sealed_pages().to_vec();
    let sealed_mnt = backing.sealed_mnt().cloned();
    // Every remaining VALIDATION check runs BEFORE the free: the
    // seed-fit arithmetic.
    check_seed_fit(args)?;

    // Close on exec (the donor sysexec `fdclose(i, CCEXEC)` loop,
    // 9k sysproc.c:519-523 — run after the args are committed, BEFORE
    // the segment frees): every fd whose chan carries the OCEXEC mark
    // leaves the table.  libthread's procexec DEPENDS on the semantics:
    // its exec-status pipe write end is opened OWRITE|OCEXEC, and the
    // parent's status read only sees EOF when the exec'ed child's copy
    // closes here — without the sweep the read parks forever and every
    // procexec caller wedges (rio's new() recvul park: the window is
    // created and the shell runs, but mousethread never returns to the
    // event loop and the whole mouse chain dies post-sweep — the
    // 19-10 Leg-1 cont 4 live defect).
    // Exec's division of the attached segments (plan 09-05), BEFORE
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
    if !released.is_empty() {
        port::println!(
            "exec: releasing {} attached segment(s), keeping {}",
            released.len(),
            kept_count
        );
    }

    // Donor sysexec clears the note machinery: a stale handler VA
    // would redirect note delivery into the NEW image, and queued
    // notes named the old image's context.  It stands right before the
    // close-on-exec sweep and after everything that can still fail:
    // above, an error returns with the old image and its notes intact;
    // from here the exec ends only in the new image or in death.
    //
    // BEFORE the sweep, not after it (plan 09-11): the sweep is how a
    // parent learns an exec took — a descriptor the child holds
    // close-on-exec (libthread's procexec; the std's spawn) ends its
    // pipe there — and a note posted on that news, a `kill` above all,
    // must outlive this exec.  With the reset after the sweep, 23 of 40
    // kills posted at once were dropped with the old image's notes
    // (measured, KVM): the parent's note landed between the two.
    proc.notify_handler = None;
    proc.note_queue.clear();
    proc.note_ureg = 0;
    proc.notified = false;
    proc.note_stack = None;
    proc.last_note_len = 0;

    close_on_exec_fds(proc);

    // FREE second: unmap every current user mapping from the (active)
    // PML4 and deallocate the phys pages; drop the old segment records
    // and byte source.  (free_user_mappings clears each leaf BEFORE
    // freeing its page — no stale translation can point at recycled
    // pages.)
    proc.free_user_mappings();
    proc.private_space = crate::swap_arch::alloc_space();
    // The released attached segments' handles go with them (plan 09-05b);
    // the inherited ones keep theirs.
    for segment in &released {
        if let Some(id) = segment.segment {
            crate::sharedseg::release(id);
        }
    }
    // SEED third.  A failure HERE is post-free: the process dies
    // loudly via the exit tail (the parent reaps the wait record like
    // any other death).
    let source = ByteSource::new(backing);
    let (user_sp, tos_va) = match install_image(proc, source, name, args, segments) {
        Ok(v) => v,
        Err(msg) => {
            port::println!("exec: post-free seed failed ({msg}) — killing pid {}", proc.pid);
            proc.free_detached_pages(&kept_records);
            crate::syscall::exit_tail(proc, msg.as_bytes());
        }
    };
    // The inherited attached segments' pages go back into the new
    // tables, each with its own leaf.
    if let Err(msg) = proc.remap_attached_pages(&kept_records) {
        port::println!(
            "exec: an attached segment's pages could not go back ({msg}) — killing pid {}",
            proc.pid
        );
        proc.free_detached_pages(&kept_records);
        crate::syscall::exit_tail(proc, msg.as_bytes());
    }

    // DIST-16: the sealed exec pages enter the registry only once the new
    // image's tables stand, so no fault can race the install.
    register_sealed_pages(proc.pid, &sealed_pages, sealed_mnt.as_ref());

    // REWRITE THE LIVE UREG in place — the return path's restore +
    // SYSRETQ enters the new image.
    frame.seed_exec_entry(tos_va as u64, user_sp as u64, entry);
    Ok(tos_va as u64)
}

// --- r9 user address-space policy (r9 owns stack-top placement,
// segment/growth policy, and the initial stack frame; text/data VAs are
// fixed by 6l in the a.out header) ---
/// Top of the user stack — the adopted discretion resolution (14-01,
/// ABI.md section 7): the 9k k10 mem.h donor values.
pub const USTACKTOP: usize = 0x0000_7fff_ffff_f000;
/// Stack-growth bound (the donor's USTKSIZE reference value).
pub const USTKSIZE: usize = 16 * 1024 * 1024;
/// Ceiling for text/data/bss VAs.
pub const USTOP: usize = USTACKTOP - USTKSIZE;

// --- a.out format (Harvey sys/include/a.out.h; the 6l-derived facts) ---
/// S_MAGIC amd64: _MAGIC(HDR_MAGIC, 26) = 0x8A97.
pub const S_MAGIC_AMD64: u32 = 0x8A97;
/// HDR_MAGIC header size: 8×BE u32 + the BE u64 entry at bytes 32..39;
/// text follows at file offset 40 (6l HEADR = 32+8).
pub const HDR_SIZE: usize = 40;
/// 6l's default text VA (INITTEXT = 0x200000 + HEADR, no -T flag) —
/// UTZERO+0x28, the seeded-entry VA touser's fixed ip mirrors.
pub const INITTEXT: usize = 0x200000 + HDR_SIZE;
/// The text mapping base: 6l includes the 40-byte header in the text
/// mapping, so text pages map from 0x200000 and the fault handler's
/// text file offset is pageVA - 0x200000.
pub const TEXT_MAP_BASE: usize = 0x200000;
/// 6l's INITRND (HEADTYPE 2 default): the data segment lands at the
/// NEXT 2 MiB boundary above text end — NOT aarch64's 64 KiB rule (the
/// A1 assumption, derived from obj.c; proven against a real 6l binary
/// at 14-05's stage-build magic assert).
pub const DATA_ALIGN: usize = 0x200000;

/// The 184-byte Ureg's planted user-entry flags: If — the user enters
/// with IF=1 (touser's R11 plant; the unmask-at-handoff discipline).
const IF: u64 = 0x200;

/// A validated a.out header (all on-disk fields big-endian).
#[derive(Debug, PartialEq)]
pub struct AoutHeader {
    pub text: u64,
    pub data: u64,
    pub bss: u64,
    pub syms: u64,
    pub entry: u64,
    /// Text VA (INITTEXT); the mapping base is TEXT_MAP_BASE (header
    /// included).
    pub text_va: usize,
    /// Data VA — the next 2 MiB-aligned VA above text end (6l's INITRND).
    pub data_va: usize,
}

/// Power-of-two round-up (the local `next_multiple_of` replacement):
/// `usize::next_multiple_of` lowers through u128 arithmetic
/// (`__multi3` — soft-float in this SSE-free kernel), a link error
/// once the syscall chain made this module's code live.  Both
/// alignments here are powers of two, so the mask form is exact.
pub(crate) fn round_up_pow2(x: usize, align: usize) -> usize {
    (x + align - 1) & !(align - 1)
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
    if magic != S_MAGIC_AMD64 {
        return Err("exec: bad a.out magic (not S_MAGIC amd64)");
    }
    // Bounds proven above: the header is 40 bytes.
    let text = be32(bytes, 4).unwrap() as u64;
    let data = be32(bytes, 8).unwrap() as u64;
    let bss = be32(bytes, 12).unwrap() as u64;
    let syms = be32(bytes, 16).unwrap() as u64;
    // The u32 entry field at 20 is vestigial on HDR_MAGIC arches; the
    // real entry point is the BE u64 at bytes 32..39.
    let entry = be64(bytes, 32).ok_or("exec: short a.out header")?;

    if text == 0 {
        return Err("exec: empty text segment");
    }
    let text_va = INITTEXT;
    if entry < text_va as u64 || entry >= text_va as u64 + text {
        return Err("exec: entry point outside text segment");
    }
    // Data VA: the next 2 MiB-aligned VA above text end (6l's INITRND
    // for HEADTYPE 2).  File offset is 40+textsize — NOT page-aligned.
    // The sum cannot overflow: u32-derived u64s on a VA below 2^47.
    let data_va = round_up_pow2(text_va + text as usize, DATA_ALIGN);
    check_data_bss_below_ustop(data_va, data, bss)?;
    Ok(AoutHeader { text, data, bss, syms, entry, text_va, data_va })
}

/// The USTOP ceiling check (the donor's, carried verbatim): data+bss
/// must leave room below the stack.  NOTE: with u32 a.out size fields
/// (~8 GiB max) against the 128 TiB user map this can never fire for a
/// parseable header — it is defense-in-depth (a future 64-bit format
/// or a moved stack policy), factored out so its boundary arithmetic
/// is host-pinned anyway.
fn check_data_bss_below_ustop(data_va: usize, data: u64, bss: u64) -> Result<()> {
    if data_va as u64 + data + bss >= USTOP as u64 {
        return Err("exec: text+data+bss exceeds USTOP");
    }
    Ok(())
}

/// Seed the forkret-shaped 184-byte Ureg at the top of the proc's kernel
/// stack (9k sysexecregs + touser shape): zeroed, then the entry state
/// planted.  The frame-return tail (14-02's syscallreturn) enters ring 3
/// from exactly this frame — CX=ip, R11=flags, the quartet loads, the
/// user sp — and the first instruction fetch faults in the first text
/// page.
pub fn seed_exec_frame(kstack_top: usize, entry: u64, user_sp: u64, tos_va: u64) -> *mut Ureg {
    let frame_ptr = (kstack_top - core::mem::size_of::<Ureg>()) as *mut Ureg;
    // SAFETY: the frame sits at the top of the proc's freshly-mapped
    // kstack (184 bytes below kstack_top — mapped by construction; the
    // host tests pass a real buffer); nothing else aliases it until the
    // first ring-3 entry.
    let frame = unsafe { &mut *frame_ptr };
    *frame = Ureg::zeroed();
    frame.seed_exec_entry(tos_va, user_sp, entry);
    frame_ptr
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn parse_aout_accepts_well_formed_s_magic() {
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0x100, 0x80, 0x40, INITTEXT as u64);
        let a = parse_aout(&h).expect("well-formed S_MAGIC header parses");
        assert_eq!(a.text, 0x1000);
        assert_eq!(a.data, 0x100);
        assert_eq!(a.bss, 0x80);
        assert_eq!(a.syms, 0x40);
        assert_eq!(a.entry, INITTEXT as u64);
        assert_eq!(a.text_va, INITTEXT);
        // data_va: the NEXT 2 MiB multiple above text end (0x201028 ->
        // 0x400000) — 6l's INITRND, not aarch64's 64 KiB rule.
        assert_eq!(a.data_va, 0x400000);
        // The pinned layout, as the table states it: text maps from
        // TEXT_MAP_BASE (header included), the data is one writable load
        // at the data VA, and the heap is the bss, from the data's end.
        let s = aout_segments(&a, HDR_SIZE as u64 + 0x1000 + 0x100 + 0x40, Vec::new())
            .expect("the table stands");
        assert_eq!(s.image.segs()[0].va, TEXT_MAP_BASE);
        assert_eq!(
            s.image.page_ranges().next(),
            Some(VirtRange::with_end(
                TEXT_MAP_BASE,
                (INITTEXT + 0x1000).next_multiple_of(PAGE_SIZE_4K)
            ))
        );
        assert_eq!(s.image.segs()[1].va, 0x400000);
        assert_eq!(s.image.segs()[1].file_end(), 0x400000 + 0x100);
        assert_eq!((s.heap.0.start, s.heap.0.end), (0x400000 + 0x100, 0x400000 + 0x100 + 0x80));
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

    /// Plan 09-18: an exec tells an ELF64 by its magic and reads its
    /// program headers into the table — the header's own load, the text,
    /// the rodata and the data each a segment with exactly its flags —
    /// and gives it an empty heap at the page after the image.  The rest
    /// of the writable load's last page is nobody's, as it is for no
    /// a.out.
    #[test]
    fn a_static_elf_executable_reads_as_its_own_image_with_an_empty_heap() {
        use crate::proc::{ByteBacking, SegKind};
        use alloc::sync::Arc;

        let file = elf(2, 62);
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
    }

    /// Plan 09-18: what r9 does not run is refused by name, through the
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
        assert_eq!(err(elf(3, 62)), "exec: a position-independent executable (ET_DYN)");
        assert_eq!(err(elf(1, 62)), "exec: not an executable");
        assert_eq!(err(elf(2, 183)), "exec: an ELF64 for another machine");
        // A header the image does not whole hold.
        let short = elf(2, 62)[..63].to_vec();
        assert_eq!(err(short), "exec: short ELF64 header");
        // A program header r9 cannot honour: the table's own entry made
        // a thread-local one.
        let mut file = elf(2, 62);
        file[0x40..0x44].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(err(file), "exec: the image has thread-local storage (PT_TLS)");
        // A page both writable and executable: the data load given X.
        let mut file = elf(2, 62);
        file[0x40 + 4 * 56 + 4..0x40 + 4 * 56 + 8].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(err(file), "exec: segment is writable and executable");
        // A load at the ceiling: the rodata placed at USTOP.
        let mut file = elf(2, 62);
        file[0x40 + 3 * 56 + 16..0x40 + 3 * 56 + 24].copy_from_slice(&(USTOP as u64).to_le_bytes());
        assert_eq!(err(file), "exec: image exceeds USTOP");
        // A table the image cuts off, and a body that ends before a load's
        // bytes do.
        let cut = elf(2, 62)[..0x40 + 5 * 56 - 1].to_vec();
        assert_eq!(err(cut), "exec: truncated binary");
        let cut = elf(2, 62)[..0x3300].to_vec();
        assert_eq!(err(cut), "exec: truncated binary");
        // More loads than a table holds: seventeen of one page each.
        let mut file = alloc::vec![0u8; 0x40 + 17 * 56];
        file[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        file[0x10..0x12].copy_from_slice(&2u16.to_le_bytes());
        file[0x12..0x14].copy_from_slice(&62u16.to_le_bytes());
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

        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0x100, 0x80, 0, INITTEXT as u64);
        let mut file = h.to_vec();
        file.extend(core::iter::repeat_n(0u8, 0x1100));
        let a = parse_aout(&h).expect("the header parses");
        let want = aout_segments(&a, file.len() as u64, Vec::new()).expect("the table stands");
        let loaded =
            read_image(&ByteBacking::Mnt { file: Arc::new(file) }).expect("the image reads");
        assert_eq!(loaded.image, want.image);
        assert_eq!(loaded.heap, want.heap);
    }

    /// Plan 09-18: for every byte of several images, the loadable-segment
    /// table an a.out header fills classifies as the three ranges did.
    /// The ranges are gone from `Segments`, the last consumers having
    /// crossed to the table; the rule they were read by is kept here, as
    /// this pin's oracle: text to its page-rounded end, the data to its
    /// end and on through the page that holds it but never past the
    /// bss's end, the bss to its end.
    #[test]
    fn the_table_an_aout_fills_classifies_as_the_ranges_did() {
        use port::image::ImageKind;

        fn as_seg_kind(kind: ImageKind) -> SegKind {
            match kind {
                ImageKind::Exec => SegKind::Text,
                ImageKind::Rodata => SegKind::Rodata,
                ImageKind::Data => SegKind::Data,
                ImageKind::Bss => SegKind::Bss,
            }
        }

        // text, data, bss: page-aligned and ragged ends, no data, bss
        // alone, no bss, a bss too short to fill the data's last page, the
        // text ending on the data's own 2 MiB boundary.
        let shapes = [
            (0x1000u32, 0x100u32, 0x80u32),
            (0x1234, 0x1800, 0x1000),
            (0x1000, 0, 0),
            (0x1000, 0, 0x8000),
            (0x1000, 0x800, 0),
            (0x1000, 0x800, 0x100),
            (0x1fffd8, 0x1234, 0x100),
            (0x8000, 0x1000, 0x1000),
            (0x8001, 0x2001, 0x2001),
        ];
        for (text, data, bss) in shapes {
            let h = aout_header(S_MAGIC_AMD64, text, data, bss, 0, INITTEXT as u64);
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
            let mut ats = alloc::vec::Vec::new();
            for edge in [
                TEXT_MAP_BASE,
                INITTEXT,
                text_end,
                round_up_pow2(text_end, PAGE_SIZE_4K),
                a.data_va,
                data_end,
                round_up_pow2(data_end, PAGE_SIZE_4K),
                bss_end,
                round_up_pow2(bss_end, PAGE_SIZE_4K),
            ] {
                ats.extend([edge - 1, edge, edge + 1]);
            }
            ats.extend((TEXT_MAP_BASE..bss_end + 0x3000).step_by(0x37));
            let text_range = TEXT_MAP_BASE..round_up_pow2(text_end, PAGE_SIZE_4K);
            let data_to = round_up_pow2(data_end, PAGE_SIZE_4K).min(bss_end.max(data_end));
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

    /// Plan 09-18: what the table says each page reads is what the fault
    /// path reads for it today — the text's file offset from the mapping
    /// base, the data's from its own base, each to its byte-exact end.
    #[test]
    fn the_tables_pages_read_what_the_fault_path_reads() {
        use port::image::{ImageKind, PageRead};

        for (text, data, bss) in
            [(0x1234u32, 0x1800u32, 0x1000u32), (0x1000, 0x800, 0x40), (0x8001, 0, 0x2000)]
        {
            let h = aout_header(S_MAGIC_AMD64, text, data, bss, 0x40, INITTEXT as u64);
            let a = parse_aout(&h).expect("the header parses");
            let file_len = HDR_SIZE as u64 + a.text + a.data + a.syms;
            let s = aout_segments(&a, file_len, Vec::new()).expect("the table stands");
            let data_file_base = HDR_SIZE as u64 + a.text;
            let data_end = a.data_va + a.data as usize;

            let text_content_end = TEXT_MAP_BASE + data_file_base as usize;
            let mut page = TEXT_MAP_BASE;
            while page < round_up_pow2(text_content_end, PAGE_SIZE_4K) {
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
            // The bss reads nothing.  Its first byte is Bss with no data
            // behind it; with data, that page is the data's and the tail
            // the heap's.
            if bss > 0 {
                let want = match data {
                    0 => ImageKind::Bss,
                    _ => s.image.page(data_end).unwrap().kind,
                };
                assert_eq!(s.image.classify(data_end, &s.heap), Some(want));
            }
        }
    }

    #[test]
    fn truncated_header_is_a_loud_named_err() {
        // Fewer bytes than HEADR — never a panic, never a partial read.
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0, 0, 0, INITTEXT as u64);
        assert_eq!(parse_aout(&h[..39]), Err("exec: short a.out header"));
        assert_eq!(parse_aout(&h[..4]), Err("exec: short a.out header"));
    }

    #[test]
    fn zero_length_input_is_a_loud_named_err() {
        assert_eq!(parse_aout(&[]), Err("exec: short a.out header"));
    }

    #[test]
    fn wrong_magic_is_a_named_err() {
        // The aarch64 R_MAGIC value must be rejected by the amd64
        // loader — a nameable mix-up class.
        let h = aout_header(0x8C47, 0x1000, 0, 0, 0, INITTEXT as u64);
        assert_eq!(parse_aout(&h), Err("exec: bad a.out magic (not S_MAGIC amd64)"));
    }

    #[test]
    fn entry_outside_text_is_a_named_err() {
        // One past the text end.
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0, 0, 0, (INITTEXT + 0x1000) as u64);
        assert_eq!(parse_aout(&h), Err("exec: entry point outside text segment"));
        // Below text_va: inside the mapped header, not inside text.
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0, 0, 0, (INITTEXT - 8) as u64);
        assert_eq!(parse_aout(&h), Err("exec: entry point outside text segment"));
    }

    #[test]
    fn empty_text_is_a_named_err() {
        let h = aout_header(S_MAGIC_AMD64, 0, 0x100, 0x80, 0, 0x200028);
        assert_eq!(parse_aout(&h), Err("exec: empty text segment"));
    }

    #[test]
    fn data_bss_overflowing_ustop_is_a_named_err() {
        // Driven at the check itself: u32 a.out fields (~8 GiB max)
        // cannot reach USTOP on the 128 TiB user map, so no synthetic
        // header can trip the parse-path call — the boundary arithmetic
        // is pinned here instead (the check is donor-carried
        // defense-in-depth; parse_aout calls this same function).
        let base = 0x400000usize;
        let exact = (USTOP - base) as u64;
        assert_eq!(
            check_data_bss_below_ustop(base, USTOP as u64, 0),
            Err("exec: text+data+bss exceeds USTOP")
        );
        // The exact boundary is >= (rejected)...
        assert_eq!(
            check_data_bss_below_ustop(base, exact, 0),
            Err("exec: text+data+bss exceeds USTOP")
        );
        // ...one byte below it is accepted.
        assert_eq!(check_data_bss_below_ustop(base, exact - 1, 0), Ok(()));
        assert_eq!(check_data_bss_below_ustop(base, 0, exact - 1), Ok(()));
        // A maximal u32-field header stays legal everywhere on the map.
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0xffff_ffff, 0xffff_ffff, 0, INITTEXT as u64);
        assert!(parse_aout(&h).is_ok());
    }

    #[test]
    fn empty_data_segment_maps_text_only() {
        // data+bss == 0: text only — no writable load, no overlap with
        // the text mapping (the empty edge), and no heap byte.
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0, 0, 0, INITTEXT as u64);
        let a = parse_aout(&h).expect("empty data segment is legal");
        assert_eq!(a.data, 0);
        assert_eq!(a.bss, 0);
        let s = aout_segments(&a, HDR_SIZE as u64 + 0x1000, Vec::new()).expect("the table stands");
        assert_eq!(s.image.segs().len(), 1, "no writable load");
        assert_eq!(
            s.image.page_ranges().next(),
            Some(VirtRange::with_end(
                TEXT_MAP_BASE,
                (INITTEXT + 0x1000).next_multiple_of(PAGE_SIZE_4K)
            ))
        );
        assert_eq!(s.heap.0.start, s.heap.0.end, "no heap byte: the break sits at the data VA");
        assert!(s.heap.0.start >= s.image.highest_end());
    }

    #[test]
    fn adjacent_segments_at_the_2mib_boundary() {
        // Text ending EXACTLY at a 2 MiB boundary puts data_va at that
        // same boundary — two adjacent segments, zero gap, zero overlap,
        // no stray page (the adjacency edge; INITTEXT = 0x200028).
        let text = (0x400000 - INITTEXT) as u32;
        assert_eq!(text, 0x1FFFD8);
        let h = aout_header(S_MAGIC_AMD64, text, 0x1234, 0x100, 0, INITTEXT as u64);
        let a = parse_aout(&h).expect("boundary-adjacent binary parses");
        assert_eq!(a.data_va, 0x400000);
        let s = aout_segments(&a, HDR_SIZE as u64 + text as u64 + 0x1234, Vec::new())
            .expect("the table stands");
        assert_eq!(
            s.image.page_ranges().next(),
            Some(VirtRange::with_end(TEXT_MAP_BASE, 0x400000))
        );
        assert_eq!(s.image.segs()[1].va, 0x400000);
        assert_eq!(s.image.segs()[1].file_end(), 0x400000 + 0x1234);
    }

    // --- 19-03 (CPU-01): the #! pre-pass pins — the donor argv order,
    // the negative shapes, and the live interpreter re-exec ---

    /// Build a file head carrying `line` padded with 'x' filler past
    /// the #! region — the head a real backing read would deliver (at
    /// least the 40-byte a.out header read, longer when the line is).
    fn shebang_head(line: &[u8]) -> alloc::vec::Vec<u8> {
        let mut v = alloc::vec![b'x'; 40.max(line.len())];
        v[..line.len()].copy_from_slice(line);
        v
    }

    /// listen's blind execl shape (listen.c:541): the caller argv is
    /// [script, serv, proto, dir].
    const SCRIPT: &[u8] = b"/bin/service/tcp17010";
    const ELEM: &[u8] = b"tcp17010";

    /// Test 1 (the donor order pin): one interpreter token produces
    /// [elem, script-path, caller.argv[1..]] — the donor substitutes
    /// elem for progarg[0] (sysproc.c:308-309) and drops the caller's
    /// argv[0] (sysproc.c:446-447).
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

    /// Test 2 (the tcp17010 shape): two #! tokens (the `-R` flag)
    /// precede the script path — remoteside's ARGBEGIN sees -R, the
    /// trailing caller args follow the script path.
    #[test]
    fn shebang_flag_tokens_precede_the_script_path() {
        let head = shebang_head(b"#!/bin/cpu -R\n");
        let pass = shebang_pass(&head, 40, SCRIPT, ELEM, &[SCRIPT, b"17010", b"tcp"])
            .expect("loud reject-free pass")
            .expect("the script sniffs as a script");
        assert_eq!(pass.interpreter, b"/bin/cpu");
        assert_eq!(
            pass.argv,
            vec![
                b"tcp17010".to_vec(),
                b"-R".to_vec(),
                b"/bin/service/tcp17010".to_vec(),
                b"17010".to_vec(),
                b"tcp".to_vec(),
            ]
        );
    }

    /// Test 3 (the donor's Ebadexec rejects): a #! line with no
    /// newline within the donor's MIN(sizeof(Exec), hdrsz) bound, and
    /// an empty token list, are LOUD rejects — and a head shorter than
    /// the marker is not a script at all (the plain path's own loud
    /// error fires, byte-identical with today).
    #[test]
    fn shebang_negative_shapes_are_loud_rejects() {
        // No newline within the 32-byte bound: the x filler buries it.
        let head = shebang_head(b"#!/bin/rc -x");
        assert!(shebang_pass(&head, 40, SCRIPT, ELEM, &[SCRIPT]).is_err());
        // The bound follows the bytes actually read, not the buffer.
        let short = b"#!/bin/rc -x no newline";
        assert!(shebang_pass(short, short.len(), SCRIPT, ELEM, &[SCRIPT]).is_err());
        // Empty token lists: bare marker, whitespace-only line.
        for line in [&b"#!\n"[..], &b"#!   \n"[..], &b"#!\t\n"[..]] {
            let head = shebang_head(line);
            assert!(shebang_pass(&head, line.len(), SCRIPT, ELEM, &[SCRIPT]).is_err());
        }
        // n < 2: NOT a script — the plain path's unchanged short-read
        // error owns this shape.
        assert_eq!(shebang_pass(&head[..1], 1, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
        assert_eq!(shebang_pass(&[], 0, SCRIPT, ELEM, &[SCRIPT]), Ok(None));
    }

    /// Test 4 (the else-branch pin): a plain a.out header sniffs
    /// Ok(None) and a short plain file still fails with today's exact
    /// error — the sniff changes nothing for binaries.
    #[test]
    fn plain_aout_head_is_not_a_script() {
        let h = aout_header(S_MAGIC_AMD64, 0x1000, 0x100, 0x80, 0x40, INITTEXT as u64);
        assert_eq!(
            shebang_pass(&h, 40, b"/amd64/bin/rc", b"rc", &[b"/amd64/bin/rc"]),
            Ok(None)
        );
        // The unchanged else-branch: a non-#! file too short for the
        // a.out header keeps read_aout's own loud error.
        let mut guard = crate::proc::new_user_proc("t-sheb-plain").expect("proc");
        let junk = alloc::sync::Arc::new(alloc::vec![b'z'; 20]);
        let r = exec_replace(
            &mut *guard,
            ByteBacking::Mnt { file: junk },
            "z",
            &[b"z"],
            &mut Ureg::zeroed(),
        );
        assert_eq!(r, Err("exec: short read of a.out header"));
    }

    /// Test 5 (the argument bound is on bytes): #! tokens plus the
    /// caller's argv grow past 32 entries without a word — the donor's
    /// nelem(progarg)=17 silent drop and the old 32-entry cap are gone —
    /// and what does not fit fails loudly (never a silent truncation).
    #[test]
    fn shebang_argv_growth_is_bounded_by_bytes() {
        // A two-token line: [elem, -x, file] = 3 from the sniff; the
        // caller's argv[1..] supplies the rest.
        let head = shebang_head(b"#!/bin/rc -x\n");
        let mut caller: alloc::vec::Vec<alloc::vec::Vec<u8>> = alloc::vec![SCRIPT.to_vec()];
        for i in 0..200u32 {
            caller.push(alloc::vec![b'a'; 2 + (i as usize % 3)]);
        }
        let slices: alloc::vec::Vec<&[u8]> = caller.iter().map(|a| a.as_slice()).collect();
        let pass = shebang_pass(&head, 40, SCRIPT, ELEM, &slices)
            .expect("a script")
            .expect("script");
        assert_eq!(pass.argv.len(), 203, "elem, the #! token, the script path, the caller's argv[1..]");
        let grown: alloc::vec::Vec<&[u8]> = pass.argv.iter().map(|a| a.as_slice()).collect();
        check_seed_fit(&grown).expect("203 small arguments fit the initial stack");
        // One argument as long as the whole eager stack cannot.
        let long = alloc::vec![alloc::vec![b'x'; EXEC_ARGS_BYTES]];
        let slices: alloc::vec::Vec<&[u8]> = long.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Err("exec: args overflow the initial stack"));
    }

    /// The initial stack's fit is exact.  EXEC_ARGS_BYTES is the room
    /// under the Tos page to a byte (plan 09-16 moved the arguments out
    /// of that page); under the string and its NUL the room must round
    /// down to 16 bytes at least the argc, argv and nil slots (24).  So
    /// the longest argument that fits is the room less 33 bytes, and
    /// one byte more fails.
    #[test]
    fn the_initial_stack_fit_is_exact() {
        assert_eq!(seed_args_va(), USTACKTOP - PAGE_SIZE_4K, "the arguments end at the Tos page's foot");
        let usable = seed_args_va() - stack_floor();
        assert_eq!(EXEC_ARGS_BYTES - usable, 0);
        assert_eq!((usable - (EXEC_ARGS_BYTES - 33) - 1) & !0xf, 32, "the fitting argument leaves 32 rounded bytes");
        assert_eq!((usable - (EXEC_ARGS_BYTES - 32) - 1) & !0xf, 16, "one more byte leaves only 16");
        let fits = alloc::vec![alloc::vec![b'x'; EXEC_ARGS_BYTES - 33]];
        let slices: alloc::vec::Vec<&[u8]> = fits.iter().map(|a| a.as_slice()).collect();
        check_seed_fit(&slices).expect("the longest argument that fits");
        let over = alloc::vec![alloc::vec![b'x'; EXEC_ARGS_BYTES - 32]];
        let slices: alloc::vec::Vec<&[u8]> = over.iter().map(|a| a.as_slice()).collect();
        assert_eq!(check_seed_fit(&slices), Err("exec: args overflow the initial stack"));
        // A thousand small arguments are a thousand: no count is left.
        let many = alloc::vec![alloc::vec![b'a'; 3]; 1000];
        let slices: alloc::vec::Vec<&[u8]> = many.iter().map(|a| a.as_slice()).collect();
        check_seed_fit(&slices).expect("1000 arguments fit");
    }

    /// A synthetic 6l-shaped a.out for the interpreter-re-exec pins.
    fn fake_aout() -> alloc::vec::Vec<u8> {
        let mut bin = alloc::vec![0u8; HDR_SIZE + 0x1000];
        bin[0..4].copy_from_slice(&S_MAGIC_AMD64.to_be_bytes());
        bin[4..8].copy_from_slice(&0x1000u32.to_be_bytes());
        bin[32..40].copy_from_slice(&(INITTEXT as u64).to_be_bytes());
        bin
    }

    /// The live half: exec_with_shebang on a #! script installs the
    /// INTERPRETER's image with the donor argv — the script never
    /// reaches parse_aout (its bytes are not an a.out at all).
    #[test]
    fn exec_with_shebang_installs_the_interpreter_image() {
        let mut guard = crate::proc::new_user_proc("t-sheb-exec").expect("proc");
        let script: alloc::vec::Vec<u8> = b"#!/amd64/bin/fake -R\n".to_vec();
        let interp = fake_aout();
        let mut resolved: alloc::vec::Vec<u8> = alloc::vec![];
        let mut resolve = |_p: &mut Proc, path: &[u8]| -> Result<ByteBacking> {
            resolved = path.to_vec();
            Ok(ByteBacking::Mnt { file: alloc::sync::Arc::new(interp.clone()) })
        };
        let mut frame = Ureg::zeroed();
        let tos = exec_with_shebang(
            &mut *guard,
            ByteBacking::Mnt { file: alloc::sync::Arc::new(script) },
            b"/bin/service/tcp17010",
            "tcp17010",
            &[b"/bin/service/tcp17010".as_slice(), b"17010".as_slice()],
            &mut frame,
            &mut resolve,
        )
        .expect("the interpreter image installs");
        assert_ne!(tos, 0);
        // The interpreter resolved by its #! token, through the seam.
        assert_eq!(resolved, b"/amd64/bin/fake");
        // The recorded argv (devproc's /proc/N/args, NUL-packed) is
        // the DONOR order: [elem, -R, script-path, caller.argv[1..]].
        assert_eq!(
            guard.argv,
            b"tcp17010\x00-R\x00/bin/service/tcp17010\x0017010\x00".to_vec()
        );
        // The live frame entered the interpreter's entry.
        assert_eq!(frame.pc as usize, INITTEXT);
        // The proc NAME is the script's leaf (donor: up->text = elem,
        // taken once before the #! branch): "tcp17010", NUL-padded.
        assert_eq!(&*guard.name, b"tcp17010");
    }

    /// The recursion cap: a #! interpreter that is itself a #! script
    /// recurses (depth 2), a THIRD expansion rejects loudly — the
    /// donor's implicit one-hop protection made explicit.
    #[test]
    fn shebang_recursion_is_capped_at_two_with_a_loud_reject() {
        // Depth-1 is fine: scriptA -> interpreter (a #! script) -> binary.
        let script_b: alloc::vec::Vec<u8> = b"#!/amd64/bin/fake\n".to_vec();
        let interp = fake_aout();
        let table: &[(&[u8], alloc::vec::Vec<u8>)] = &[
            (b"/amd64/bin/scriptb", script_b),
            (b"/amd64/bin/fake", interp),
        ];
        let mut resolve = |_p: &mut Proc, path: &[u8]| -> Result<ByteBacking> {
            table
                .iter()
                .find(|(k, _)| *k == path)
                .map(|(_, v)| ByteBacking::Mnt { file: alloc::sync::Arc::new(v.clone()) })
                .ok_or("test: unknown interpreter")
        };
        let mut guard = crate::proc::new_user_proc("t-sheb-depth-ok").expect("proc");
        let mut frame = Ureg::zeroed();
        exec_with_shebang(
            &mut *guard,
            ByteBacking::Mnt { file: alloc::sync::Arc::new(b"#!/amd64/bin/scriptb\n".to_vec()) },
            b"/bin/a",
            "a",
            &[b"/bin/a".as_slice()],
            &mut frame,
            &mut resolve,
        )
        .expect("two hops reach the binary");
        // Depth-2: scriptA -> scriptB -> scriptC(#!) -> the third
        // expansion is the loud reject.
        let script_c: alloc::vec::Vec<u8> = b"#!/amd64/bin/fake\n".to_vec();
        let table2: &[(&[u8], alloc::vec::Vec<u8>)] = &[
            (b"/amd64/bin/scriptb", b"#!/amd64/bin/scriptc\n".to_vec()),
            (b"/amd64/bin/scriptc", script_c.clone()),
            (b"/amd64/bin/fake", fake_aout()),
        ];
        let mut resolve2 = |_p: &mut Proc, path: &[u8]| -> Result<ByteBacking> {
            table2
                .iter()
                .find(|(k, _)| *k == path)
                .map(|(_, v)| ByteBacking::Mnt { file: alloc::sync::Arc::new(v.clone()) })
                .ok_or("test: unknown interpreter")
        };
        let mut guard2 = crate::proc::new_user_proc("t-sheb-depth-bad").expect("proc");
        let mut frame2 = Ureg::zeroed();
        let r = exec_with_shebang(
            &mut *guard2,
            ByteBacking::Mnt { file: alloc::sync::Arc::new(b"#!/amd64/bin/scriptb\n".to_vec()) },
            b"/bin/a",
            "a",
            &[b"/bin/a".as_slice()],
            &mut frame2,
            &mut resolve2,
        );
        assert_eq!(r, Err("exec: hash-bang recursion too deep"));
    }

    #[test]
    fn seed_exec_frame_plants_the_184_byte_ureg_entry_state() {
        // A real host buffer stands in for the proc kstack: the frame
        // lands at kstack_top - 184 and every planted field is read back
        // at the ABI.md byte offsets — the witness against the frozen
        // layout and the fields 14-02's touser/syscallreturn consume.
        let mut kstack = [0u8; 256];
        let kstack_top = kstack.as_ptr() as usize + kstack.len();
        let entry = (INITTEXT + 0x40) as u64;
        let user_sp = 0x0000_7fff_ff00_0000u64;
        let tos_va = 0x0000_7fff_feff_ff00u64;
        let frame = seed_exec_frame(kstack_top, entry, user_sp, tos_va);
        assert_eq!(frame as usize + core::mem::size_of::<Ureg>(), kstack_top);
        // SAFETY: frame names the seeded Ureg inside the test buffer;
        // every read below is at a frozen ABI offset inside 184 bytes.
        let read = |off: usize| -> u64 {
            unsafe { ((frame as usize + off) as *const u64).read_unaligned() }
        };
        let read16 = |off: usize| -> u16 {
            unsafe { ((frame as usize + off) as *const u16).read_unaligned() }
        };
        // ax carries the Tos pointer — the exec-return contract (the
        // donor's sysexecregs return riding AX; main9.s stores AX into
        // _tos; 6l fuses the same prologue into main9-less mains like
        // boot(8)'s).  bp (the 6c FIRST-ARG register) stays zero —
        // argc arrives on the stack and main9's prologue reloads it.
        assert_eq!(read(0), tos_va);
        assert_eq!(read(48), 0); // bp
        // type: the donor's "fiction for acid" (sysexecregs).
        assert_eq!(read(128), 64);
        // ip: the a.out entry field.
        assert_eq!(read(144), entry);
        // cs/ss: the flat user selectors, the values syscallentry
        // constructs and userureg checks (witnessed 0x23/0x1b in
        // trap.rs's const asserts).
        assert_eq!(read(152), 0x23);
        assert_eq!(read(176), 0x1b);
        // flags = If — the user enters with IF=1.
        assert_eq!(read(160), IF);
        // sp: the seeded user stack.
        assert_eq!(read(168), user_sp);
        // The packed segment quartet: the flat user data selector in all
        // four (touser's DS/ES/FS/GS plant).
        assert_eq!(read16(120), 0x1b);
        assert_eq!(read16(122), 0x1b);
        assert_eq!(read16(124), 0x1b);
        assert_eq!(read16(126), 0x1b);
        // Everything the seed does not plant stays zero.
        assert_eq!(read(8), 0); // bx
        assert_eq!(read(136), 0); // ecode
    }

    /// The close-on-exec sweep (the donor sysexec `fdclose(i, CCEXEC)`
    /// loop, sysproc.c:519-523): exec_replace closes every fd whose
    /// chan carries the OCEXEC mark and keeps every plain fd.  The live
    /// wedge this pins: libthread procexec's exec-status pipe write end
    /// is OWRITE|OCEXEC — without the sweep the exec'ed child keeps the
    /// write end open, the parent's status read never EOFs, procexec
    /// never sendul's the pid, and every libthread caller of it parks
    /// (rio's new() recvul: the window is created and the shell runs,
    /// but mousethread never returns to the event loop and the mouse
    /// chain dies post-sweep — 19-10 Leg-1 cont 4's live defect).
    #[test]
    fn exec_replace_closes_cexec_fds_and_keeps_plain_fds() {
        let mut guard = crate::proc::new_user_proc("t-cexec").expect("proc");
        // A cexec-marked chan and a plain chan, both close-dispatch-safe
        // synthetic CONS chans (copen false: close_chan's arms no-op).
        let mut marked = port::dat::Chan::new(
            port::dat::DEV_CONS,
            port::dat::Qid { path: 1, vers: 0, typ: port::dat::QTFILE },
            port::dat::ORDWR,
        );
        marked.cexec = true;
        let plain = port::dat::Chan::new(
            port::dat::DEV_CONS,
            port::dat::Qid { path: 2, vers: 0, typ: port::dat::QTFILE },
            port::dat::ORDWR,
        );
        let fd_marked = guard.fd_install_lowest(marked).expect("install marked");
        let fd_plain = guard.fd_install_lowest(plain).expect("install plain");
        let mut frame = Ureg::zeroed();
        let bin = fake_aout();
        exec_replace(
            &mut *guard,
            ByteBacking::Mnt { file: alloc::sync::Arc::new(bin) },
            "t-cexec",
            &[b"t-cexec".as_slice()],
            &mut frame,
        )
        .expect("the image installs");
        // The marked fd left the table; the plain fd survives.
        assert!(
            guard.fd_group.lock(&port::mcslock::LockNode::new()).get(fd_marked).is_none(),
            "the OCEXEC-marked fd must close at exec"
        );
        assert!(
            guard.fd_group.lock(&port::mcslock::LockNode::new()).get(fd_plain).is_some(),
            "a plain fd must survive exec"
        );
    }

    /// The top eight bytes of the Tos page — `[USTACKTOP - 8, USTACKTOP)`,
    /// above the 88-byte Tos struct — are userland's own (Phase 9's D-03:
    /// a thread of the std keeps the pointer to its thread-local table
    /// there, plan 09-08).  Of the whole page the seed writes one field
    /// of the struct, cyclefreq, and nothing else: no byte above the
    /// struct, none below it (the arguments end at the page's foot since
    /// plan 09-16, so a later `rfork(RFSTACK)` can share every other
    /// stack page), and of the struct that field alone.
    #[test]
    fn the_seed_leaves_the_tos_page_top_to_userland() {
        let mut guard = crate::proc::new_user_proc("t-tos").expect("proc");
        let mut frame = Ureg::zeroed();
        let bin = fake_aout();
        let tos = exec_replace(
            &mut *guard,
            ByteBacking::Mnt { file: alloc::sync::Arc::new(bin) },
            "t-tos",
            &[b"t-tos".as_slice()],
            &mut frame,
        )
        .expect("the image installs");
        assert_eq!(tos as usize, seed_tos_va());
        // The struct's end and the page's: eight bytes apart, the slot.
        assert_eq!(seed_tos_va() + TOS_SIZE, USTACKTOP - 8);
        let page = USTACKTOP - PAGE_SIZE_4K;
        let pa = guard.resident_phys(page).expect("the Tos page is mapped");
        // SAFETY: `pa` is the seed page `resident_phys` names for this
        // proc — the alias `write_stack_bytes` writes through — and one
        // page is read, its own length.
        let bytes = unsafe { core::slice::from_raw_parts(crate::proc::phys_ptr(pa), PAGE_SIZE_4K) };
        assert!(
            bytes[PAGE_SIZE_4K - 8..].iter().all(|&b| b == 0),
            "the seed wrote above the Tos struct"
        );
        let at = seed_tos_va() - page;
        assert!(
            bytes[..at].iter().all(|&b| b == 0),
            "the seed wrote below the Tos struct: an argument or a frame stands in the Tos page"
        );
        // The first frame stands under the Tos page: the page it shares
        // at an RFSTACK fork is a stack page and not this one.
        assert!(frame.sp < seed_args_va() as u64, "user sp is in the Tos page");
        for i in 0..TOS_SIZE {
            if (TOS_CYCLEFREQ..TOS_CYCLEFREQ + 8).contains(&i) {
                continue;
            }
            assert_eq!(bytes[at + i], 0, "Tos byte {i} is written at exec; cyclefreq alone is");
        }
        // The one write: the TSC's rate, at Tos offset 40.
        let freq = u64::from_le_bytes(
            bytes[at + TOS_CYCLEFREQ..at + TOS_CYCLEFREQ + 8].try_into().unwrap(),
        );
        assert_eq!(freq, crate::platform::q35::timer::tsc_hz().unwrap_or(0));
    }
}
