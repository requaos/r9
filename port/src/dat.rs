extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::result::Result;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::attach::SharedId;
use crate::mcslock::Lock;
use crate::paqfs::PaqDir;

/// A device/kernel error carrying a static message — the port crate's
/// `Result<T, &'static str>` convention applied at the Dev-trait boundary
/// (dat.rs's own `Error` type for the trait signatures below).
pub struct Error(pub &'static str);

/// Device-table index of the serving device.  A generated devtab arrives
/// with the multi-device era; until then the device
/// set carries these index values as a convention: devroot = 0, devcons =
/// 1, devproc-lite = 2 (the per-process note channel), devenv =
/// 3 (the per-pgrp environment device).
pub const DEV_ROOT: usize = 0;
pub const DEV_CONS: usize = 1;
pub const DEV_PROC: usize = 2;
pub const DEV_ENV: usize = 3;
/// devpipe (the Arc-shared blocking queue; registry rune '|'),
/// devdup (per-fd files '#d/N'; rune 'd'), devsrv (the '#s' service
/// registry; rune 's').
pub const DEV_PIPE: usize = 4;
pub const DEV_DUP: usize = 5;
pub const DEV_SRV: usize = 6;
/// devmnt — the kernel 9P client (the mount half).  Chans in a
/// mounted tree carry this index plus the session Arc and their
/// server-side fid (the Chan `mnt`/`mnt_fid` slots land with the device).
pub const DEV_MNT: usize = 7;
/// devether — the ethernet device `#l` (NETDRV-03; the registry rune
/// 'l').  No per-chan private slot: the qid path encodes the
/// conversation (netif.rs's NETQID scheme) and the single `ether0`
/// Netif is a module static this era.
pub const DEV_ETHER: usize = 8;
/// devip — the IP protocol device `#I` (NETIP-02; the registry rune
/// 'I').  The devip-exact /net file tree over smoltcp sockets; the qid
/// path encodes proto/conv/file (devip.rs's QID(p,c,y) scheme — its
/// OWN packing, never netif's).
pub const DEV_IP: usize = 9;
/// devcap — the capability device `#¤`. Attached only under the dev_cap
/// config key (namec's registry arm); the qid paths are the donor's
/// Qdir/Qhash/Quse enum values.
pub const DEV_CAP: usize = 10;

/// devssl — the `#D` device hard-coded by pushssl.
/// The qid paths carry the donor's QID(c,y)=(c<<5)|y layout.
pub const DEV_SSL: usize = 11;
/// devsd — the storage device `#S` (`sdF<n>/data`). Attached only under the
/// dev_sd config key (namec's registry arm); the qid path packs the
/// donor's four fields: type, partition index, unit, controller letter.
pub const DEV_SD: usize = 12;
/// `#m` — the live two-VM mesh export/dial control (DIST-15 Part B).
pub const DEV_MESH: usize = 13;
/// VirtIO-GPU Venus device `#G`, attached only under `dev_gpu`.
pub const DEV_GPU: usize = 14;
/// Native draw device `#i`. Software drawing everywhere; a live 2D scanout
/// when the GPU bind published one.
pub const DEV_DRAW: usize = 15;
/// devaudio — the VirtIO-Sound `#A` device (the registry rune 'A').
/// `/dev/audio`, `/dev/audioctl` and `/dev/audiostat` over the modern
/// `virtio-sound-pci` device the arch bind published.
pub const DEV_AUDIO: usize = 16;
/// VirtIO multiport console `#P`: `/dev/virtio-ports/{ctl, cc, <name>}` over the
/// `virtio-serial-pci` device the arch bind published.
pub const DEV_VIRTIO_PORT: usize = 17;
/// devvm — the hypervisor `#V` device (the registry rune 'V').  The
/// `/dev/vm` tree over the arch's safe `VmHypervisor` backend.
pub const DEV_VM: usize = 18;

/// Plan 9 open-mode values (`sys/include/libc.h`). The low
/// two bits are an access-MODE field (not a bit set); the upper bits are
/// flags.
pub const OREAD: u32 = 0;
pub const OWRITE: u32 = 1;
pub const ORDWR: u32 = 2;
pub const OEXEC: u32 = 3;
pub const OTRUNC: u32 = 16;
pub const OCEXEC: u32 = 32;
pub const ORCLOSE: u32 = 64;
pub const OEXCL: u32 = 4096;
/// Mask for the access-mode field (the low two bits).
pub const OMASK: u32 = 3;

/// Plan 9 Qid type bytes used by the syscall layer's directory checks.
pub const QTDIR: u8 = 0x80;
pub const QTFILE: u8 = 0x00;

/// Mount/bind flag bits (`sys/include/libc.h`). The
/// low two bits are the ORDER field (MREPL replaces; MBEFORE/MAFTER union
/// before/after); MCREATE permits creation in a mounted directory; MMASK
/// bounds the valid set (sysfile.c bindmount's (flag&~MMASK) check).
pub const MREPL: u32 = 0x0000;
pub const MBEFORE: u32 = 0x0001;
pub const MAFTER: u32 = 0x0002;
pub const MCREATE: u32 = 0x0004;
pub const MCACHE: u32 = 0x0010;
/// `MNT_MESH_SOFT`: bypass a degraded mesh peer instead of wedging.
pub const MNT_MESH_SOFT: u32 = 0x0020;
/// `MAEAD`: mount(2) only — run the `9P2000.aead` client bootstrap over the
/// fd through the caller's `/mnt/factotum/rpc`; never stored on an entry.
pub const MAEAD: u32 = 0x0040;
pub const MORDER: u32 = 0x0003;
pub const MMASK: u32 = 0x0037;

/// One mounted entry in a pgrp union chain (the donor's
/// `Mount`, chan.c): the chan that appears at the mount point, the frozen
/// flag bits carried on the entry (cmount records MCREATE here), and the
/// mount id (diagnostics + pgrpcpy order bookkeeping).  The mount TABLE
/// machinery lives in pgrp.rs; this is the shared vocabulary type.
pub struct MountEntry {
    /// The mounted chan (what resolution sees at the target).
    pub to: Chan,
    /// Frozen flag bits (MCREATE; the order bits live in chain position).
    pub mflag: u32,
    /// Monotonic mount id.
    pub mountid: u64,
    /// What `#p/N/ns` names a `mount(2)` entry by (the donor's
    /// `srvname(mchan)` and `cm->spec`); shared by the RFNAMEG copy, never
    /// carried into a resolution snapshot.
    pub label: Option<alloc::sync::Arc<MountLabel>>,
}

/// A mount's `ns` words: the service file it was mounted from, and its spec.
#[derive(Debug, PartialEq, Eq)]
pub struct MountLabel {
    pub source: Vec<u8>,
    pub spec: Vec<u8>,
}

/// A kernel channel — an open-file handle bound to a device.  Grown from
/// the placeholder skeleton for the device set: devroot
/// chans carry their paqfs directory entry in the crate-private slot.
pub struct Chan {
    /// This chan's current qid (file identity: path+vers+type).
    pub qid: Qid,
    /// The channel is backed by the cleartext legacy gateway (D-10):
    /// set by the gateway's attach and walk, threaded through every dup
    /// and clone.  A process that took `RFNOLEGACY` may not walk, open,
    /// bind or mount it.
    pub untrusted_wire: bool,
    /// Freshly reattached for canonical export, rather than copied from a caller.
    pub(crate) export_reattached: bool,
    /// Open mode (the O* constants above; OEXEC marks exec-opens per donor
    /// convention).
    pub mode: u32,
    /// Channel offset — the streaming read/write position (pread/pwrite
    /// with offset -1 use and advance this). For an fd op this is the
    /// working copy of `shared_off`, loaded by op_clone, stored by op_done.
    pub offset: u64,
    /// The one offset of an open file (Plan 9's one chan, one offset):
    /// dup/fork of an OPEN chan and op_clone share it; Chan::new and the
    /// dup of an unopened (walked) chan mint a fresh one, so each open has
    /// its own.
    pub(crate) shared_off: Arc<AtomicU64>,
    /// `offset` as last synced with `shared_off`: op_done stores back only
    /// if the op moved off it (an explicit-offset pread is a no-op), and
    /// dup publishes a direct advance past it.
    pub(crate) op_base: u64,
    /// Device-table index of the serving device.
    pub dev: usize,
    /// The donor's `c->devno` (chan.c): the DEVICE-INSTANCE discriminator
    /// mount-table identity needs.  0 for every single-instance device;
    /// devmnt stamps each 9P session with its own id (the donor's
    /// devmnt.c `c->devno = mntalloc.id++`) so two mounted trees whose
    /// servers hand out colliding qids never blur into one identity —
    /// eqchanddq's (dc, devno, qid.path) triple, the mount-consult key.
    pub devno: u32,
    /// Walked-path bookkeeping (device-maintained; for diagnostics/walks).
    pub path: Vec<u8>,
    /// Private devroot slot: the paqfs entry this chan currently names.
    /// (Written/read by devroot; the syscall PREAD consumes it.)
    pub(crate) paqdir: Option<PaqDir>,
    /// The pipe this chan references (devpipe chans
    /// ONLY — the dir chan from attach and the two end chans).  The Arc
    /// is the shared-queue handle BOTH pipe ends reference: a write on
    /// one end is readable on the other after a fork/dup.  None for every
    /// non-pipe chan.
    pub(crate) pipe: Option<Arc<Lock<crate::devpipe::Pipe>>>,
    /// The donor's COPEN — set by namec::open_chan (the single
    /// open funnel; namec::create_chan sets it for creates).  Read by
    /// dup's pipe-reference rule and namec::close_chan's dispatch.
    pub(crate) copen: bool,
    /// OCEXEC removes this descriptor at exec. Closing the child's status
    /// pipe then delivers EOF to the parent waiting in procexec.
    pub cexec: bool,
    /// One token per ORCLOSE open or create, shared by dup and op_clone.
    /// Local `#s` and `#e` removal is attempted only by a closer observing
    /// one remaining reference. Mounted files rely on server-side clunk.
    pub(crate) rclose: Option<Arc<()>>,
    /// The devmnt 9P session — set by
    /// devmnt::fversion on the PIPE chan (the donor's `c->mux`; sys_mount
    /// finds it there) and carried by every DEV_MNT chan in the mounted
    /// tree.  dup CLONES the Arc: devsrv's posted clone of the boot pipe
    /// carries the session to settime/newns's mounts.
    pub(crate) mnt: Option<Arc<crate::devmnt::Mnt>>,
    /// The server-side fid this chan names (DEV_MNT chans only; None =
    /// fid-less).  The fid is Arc'd — dup() CLONES
    /// the Arc (the fid's reference count is real, shared across every
    /// dup/open of the same walked chan), and the close dispatch
    /// (devmnt::clunk_if_last) Tclunks only when the LAST ref leaves
    /// (Arc::strong_count == 1).
    pub(crate) mnt_fid: Option<Arc<u32>>,
    /// Transfer unit reported by `#d/Nctl`. Mounted opens and creates clamp
    /// the reply to the session's per-RPC cap; pipe opens report 64 KiB
    /// independently of the queue capacity. Other chans default to zero.
    pub iounit: u32,
    /// The union at directory open (`c->umh`, `c->uri` and `c->umc`):
    /// the mount point's members in chain order, the one being read and
    /// that member's opened chan, behind a try-enter cell — a member's
    /// read can block (a mount's RPC), which the cell is held across by
    /// design and an MCS lock never may be.  None for every other chan.
    /// dup and op_clone share the Arc: one open file, one position,
    /// however many descriptors name it.  The last reference's drop
    /// closes the member's chan (the donor's chanfree).
    pub(crate) union_dir: Option<Arc<crate::mcslock::BusyCell<crate::namec::UnionRead>>>,
    /// A file-backed ring segment this open chan names (`#M`/`#m` ring):
    /// `segattach_fd` maps this exact segment, and the close path releases
    /// the fd's reference.
    pub(crate) ring: Option<SharedId>,
    /// The note group a `/proc/n/notepg` open latched (the donor's
    /// `c->pgrpid.vers`); 0 for every other chan.
    pub(crate) noteid: u64,
}

impl Chan {
    pub fn new(dev: usize, qid: Qid, mode: u32) -> Chan {
        Chan {
            qid,
            untrusted_wire: false,
            export_reattached: false,
            mode,
            offset: 0,
            shared_off: Arc::new(AtomicU64::new(0)),
            op_base: 0,
            dev,
            devno: 0,
            path: Vec::new(),
            paqdir: None,
            pipe: None,
            copen: false,
            cexec: false,
            rclose: None,
            mnt: None,
            mnt_fid: None,
            iounit: 0,
            union_dir: None,
            ring: None,
            noteid: 0,
        }
    }

    /// A directory this chan opened at a union of two or more members:
    /// its reads run through them all (`namec::pread`).
    pub fn is_union_dir(&self) -> bool {
        self.union_dir.is_some()
    }

    /// Mark the chan open (COPEN) OUTSIDE the funnel — the one
    /// legitimate caller is proc.rs's fd 0/1/2 preopen (those fds are
    /// open by construction; never opened through open_chan).
    pub fn mark_open(&mut self) {
        self.copen = true;
    }

    /// The file-backed ring segment this open chan names, if any.
    pub fn ring_segment(&self) -> Option<SharedId> {
        self.ring
    }

    /// The devmnt server fid this chan names, if any.
    pub fn mnt_fid_value(&self) -> Option<u32> {
        self.mnt_fid.as_ref().map(|fid| **fid)
    }

    /// The open file's current offset, as every fd sharing it sees it.
    pub fn shared_offset(&self) -> u64 {
        self.shared_off.load(Ordering::Relaxed)
    }

    /// Identity of the shared offset cell: equal for dup/fork siblings,
    /// distinct for independent opens of the same file.
    pub fn shared_offset_identity(&self) -> usize {
        Arc::as_ptr(&self.shared_off) as usize
    }

    /// Whether closer must run ORCLOSE for this chan's last reference.
    pub fn rclose_active(&self) -> bool {
        self.rclose.is_some()
    }

    /// The devmnt 9P session on this chan (sys_mount's lookup).
    /// Set only by devmnt::fversion (in-crate); read cross-crate here.
    pub fn mnt_session(&self) -> Option<Arc<crate::devmnt::Mnt>> {
        self.mnt.clone()
    }

    /// Value-dup for rfork's fd-table copy: a fresh Chan naming the
    /// same file/device (same dev/qid/mode; the paqfs entry handle is
    /// cloned).  An OPEN chan's copy shares its offset (Plan 9's one
    /// chan, one offset across dup and fork); an unopened chan's copy is
    /// a walk result headed for its own open and gets a fresh one.
    ///
    /// THE PIPE EXCEPTION: an OPEN PIPE END chan's
    /// value copy is a NEW OPEN REFERENCE to the shared queue (the donor's
    /// cclone+incref shape): the Arc is cloned (the bytes stay shared) and
    /// the pipe's open-end count bumps.  Without this rule a fork/dup'd
    /// pipe's ends would diverge into per-chan copies and connectembed's
    /// 9P exchange would deadlock silently.
    ///
    /// THE ETHER EXCEPTION (the same rule, devether's conversation
    /// files): an OPEN data/ctl chan's value copy bumps the
    /// conversation's inuse count — each fd copy close-dispatches
    /// independently, so the count must track copies or the last-close
    /// reset would fire early.
    pub fn dup(&self) -> Chan {
        if self.copen && let Some(pipe) = &self.pipe {
            crate::devpipe::ref_open_end(pipe, self.qid.path);
        }
        if self.copen && self.dev == DEV_ETHER {
            crate::devether::ref_open(self.qid.path);
        }
        // THE DEVIP EXCEPTION (the same rule, devip's conversation
        // files): an OPEN ctl/data/err chan's value copy bumps the
        // conv's open count — rfork/dup'd fds close-dispatch
        // independently, so the count must track copies or the
        // last-close reset (closeconv) would fire early.
        if self.copen && self.dev == DEV_IP {
            crate::devip::ref_open(self.qid.path);
        }
        // An open #D ctl/data chan's value copy bumps the
        // conv's refc — a 9P session's io dup (devmnt::fversion over a
        // pushssl fd) must keep the conversation alive past the caller's
        // close, or every post-mount rpc of the mounted session dies
        // with the hung-up conversation (cpu -R's /mnt/term).
        if self.copen && self.dev == DEV_SSL {
            crate::devssl::ref_open(self.qid.path);
        }
        // An open GPU context or draw client
        // file's copy bumps its open count — an rfork/dup'd fd's close
        // must not free the context or client while another copy lives.
        if self.copen && self.dev == DEV_GPU {
            crate::devgpu::ref_open(self.qid.path);
        }
        if self.copen && self.dev == DEV_DRAW {
            crate::devdraw::ref_open(self.qid.path);
        }
        // THE DEVVM EXCEPTION: an open VM node's copy is another open
        // reference — the last close destroys the backend VM, so a
        // dup'd fd must keep it alive.
        if self.copen && self.dev == DEV_VM {
            crate::devvm::ref_open(self.qid.path);
        }
        if self.copen && self.dev == DEV_VIRTIO_PORT {
            crate::devvirtioport::ref_open(self.qid.path);
        }
        if let Some(id) = self.ring
            && self.dev != DEV_VM
            && self.dev != DEV_GPU
        {
            crate::attach::retain_ring(id);
        }
        let (offset, shared_off) = if self.copen {
            // A chan advanced directly (outside an fd table) publishes it.
            if self.offset != self.op_base {
                self.shared_off.store(self.offset, Ordering::Relaxed);
            }
            (self.shared_offset(), self.shared_off.clone())
        } else {
            (self.offset, Arc::new(AtomicU64::new(self.offset)))
        };
        Chan {
            qid: self.qid,
            untrusted_wire: self.untrusted_wire,
            export_reattached: self.export_reattached,
            mode: self.mode,
            offset,
            shared_off,
            op_base: offset,
            dev: self.dev,
            devno: self.devno,
            path: self.path.clone(),
            paqdir: self.paqdir.clone(),
            pipe: self.pipe.clone(),
            copen: self.copen,
            cexec: self.cexec,
            rclose: self.rclose.clone(),
            mnt: self.mnt.clone(),
            mnt_fid: self.mnt_fid.clone(),
            iounit: self.iounit,
            union_dir: self.union_dir.clone(),
            ring: self.ring,
            noteid: self.noteid,
        }
    }

    /// The transient OP-REFERENCE clone (fdgrp.rs's op_ref/op_done pair —
    /// the donor's fdtochan incref/unlock shape): a value clone that
    /// shares the pipe/mnt/fid Arcs WITHOUT dup()'s open-count bumps.  A
    /// syscall holding an op-ref is not a new OPEN, so devpipe's qref /
    /// devether's ref / devip's conv inuse must NOT move — and the slot
    /// keeps its chan the whole time, so a shared-group sibling's
    /// CONCURRENT op on the same fd (libthread's whole shape: aan's
    /// blocked reader proc and writer proc ride one netfd) never sees an
    /// emptied slot.
    pub fn op_clone(&self) -> Chan {
        Chan {
            qid: self.qid,
            untrusted_wire: self.untrusted_wire,
            export_reattached: self.export_reattached,
            mode: self.mode,
            offset: self.offset,
            shared_off: self.shared_off.clone(),
            op_base: self.op_base,
            dev: self.dev,
            devno: self.devno,
            path: self.path.clone(),
            paqdir: self.paqdir.clone(),
            pipe: self.pipe.clone(),
            copen: self.copen,
            cexec: self.cexec,
            rclose: self.rclose.clone(),
            mnt: self.mnt.clone(),
            mnt_fid: self.mnt_fid.clone(),
            iounit: self.iounit,
            union_dir: self.union_dir.clone(),
            ring: self.ring,
            noteid: self.noteid,
        }
    }

    /// A concurrent close can leave the operation holding the last fid or
    /// ORCLOSE token. Check both without decrementing device open counts:
    /// `op_clone` never incremented those counts.
    pub fn drop_op_ref(&self) {
        if self.dev == DEV_MNT {
            crate::devmnt::clunk_if_last(self);
        }
        // `FdGroup::op_done` can reach removal under the fd-group lock.
        crate::namec::remove_if_last_rclose(self);
    }

    /// The device open reference an fd op holds while it runs (Harvey's
    /// fdtochan incref), so a sibling's close cannot run the device close
    /// under it.  Covers the devip, devether and devssl conversation files,
    /// pipe ends, devdraw clients, devgpu contexts, devvm VMs and
    /// devvirtioport ports: every open count `Chan::dup` moves.  Runs under
    /// the fd-group spin lock, so each arm is short and never sleeps (the
    /// draw, gpu, vm and port bumps are queued).
    pub(crate) fn hold_op_open(&self) {
        if !self.copen {
            return;
        }
        match self.dev {
            DEV_IP => crate::devip::ref_open(self.qid.path),
            DEV_ETHER => crate::devether::ref_open(self.qid.path),
            DEV_PIPE => {
                if let Some(pipe) = &self.pipe {
                    crate::devpipe::ref_open_end(pipe, self.qid.path);
                }
            }
            DEV_SSL => crate::devssl::ref_open(self.qid.path),
            DEV_DRAW => crate::devdraw::ref_open(self.qid.path),
            DEV_GPU => crate::devgpu::ref_open(self.qid.path),
            DEV_VM => crate::devvm::ref_open(self.qid.path),
            DEV_VIRTIO_PORT => crate::devvirtioport::ref_open(self.qid.path),
            _ => {}
        }
    }

    /// Drop the reference `hold_op_open` took; the last one runs the
    /// device close (Harvey's cclose after the op).  Never under the
    /// fd-group lock.
    pub fn release_op_open(self) {
        if !self.copen {
            return;
        }
        match self.dev {
            DEV_IP => crate::devip::close(&self),
            DEV_ETHER => crate::devether::close(&self),
            DEV_PIPE => crate::devpipe::close(&self),
            DEV_SSL => crate::devssl::close(&self),
            DEV_DRAW => crate::devdraw::close(&self),
            DEV_GPU => crate::devgpu::close(&self),
            DEV_VM => crate::devvm::close(&self),
            DEV_VIRTIO_PORT => crate::devvirtioport::close(&self),
            _ => {}
        }
    }
}

/// Little-endian stat(5) record: 41 fixed bytes including `size`, then
/// name, uid, gid and muid, each with a u16 byte count even when empty.
/// Callers must reserve 49 bytes plus the string data and ensure the
/// record excluding its two-byte size prefix fits in u16.
pub(crate) struct StatWriter<'a> {
    pub buf: &'a mut [u8],
    pub p: usize,
}

impl<'a> StatWriter<'a> {
    /// The fixed part is 41 bytes (size[2] type[2] dev[4] qid[13] mode[4]
    /// atime[4] mtime[4] length[8]); the cursor starts past the size
    /// prefix (written by finish).
    pub(crate) fn new(buf: &'a mut [u8]) -> StatWriter<'a> {
        StatWriter { buf, p: 2 }
    }
    pub(crate) fn u8(&mut self, v: u8) {
        self.buf[self.p] = v;
        self.p += 1;
    }
    pub(crate) fn u16(&mut self, v: u16) {
        self.buf[self.p..self.p + 2].copy_from_slice(&v.to_le_bytes());
        self.p += 2;
    }
    pub(crate) fn u32(&mut self, v: u32) {
        self.buf[self.p..self.p + 4].copy_from_slice(&v.to_le_bytes());
        self.p += 4;
    }
    pub(crate) fn u64(&mut self, v: u64) {
        self.buf[self.p..self.p + 8].copy_from_slice(&v.to_le_bytes());
        self.p += 8;
    }
    pub(crate) fn string(&mut self, s: &[u8]) {
        self.u16(s.len() as u16);
        self.buf[self.p..self.p + s.len()].copy_from_slice(s);
        self.p += s.len();
    }
    /// Write the size prefix (bytes used minus the prefix itself) and
    /// return the TOTAL byte count (prefix included) — the convD2M/sysstat
    /// return contract.
    pub(crate) fn finish(self) -> u64 {
        let n = (self.p - 2) as u16;
        self.buf[0..2].copy_from_slice(&n.to_le_bytes());
        self.p as u64
    }
}

pub trait Dev {
    fn reset();
    fn init();
    fn shutdown();
    fn attach(spec: &[u8]) -> Chan;
    fn walk(&self, c: &Chan, nc: &mut Chan, name: &[&[u8]]) -> Walkqid;
    fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<(), Error>;
    fn open(&mut self, c: &Chan, mode: u32) -> Chan;
    fn create(&mut self, c: &mut Chan, name: &[u8], mode: u32, perms: u32);
    fn close(&mut self, c: Chan);
    fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64, Error>;
    fn bread(&mut self, c: &mut Chan, bnum: u64, offset: u64) -> Result<Block, Error>;
    fn write(&mut self, c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64, Error>;
    fn bwrite(&mut self, c: &mut Chan, block: &Block, offset: u64) -> Result<u64, Error>;
    fn remove(&mut self, c: &mut Chan);
    fn wstat(&mut self, c: &mut Chan, sb: &[u8]) -> Result<(), Error>;
    fn power(&mut self, on: bool);
    fn config(&mut self /* other args */) -> Result<(), Error>;
}

pub struct Block {
    // TODO(cross): block linkage.
    _rp: usize,
    _wp: usize,
    _lim: *const u8,
    _base: *mut u8,
    _flag: u16,
    _checksum: u16,
    _magic: u32,
}

/// Unique file identity (9P/Plan 9 Qid: path+vers+type).
#[derive(Clone, Copy, Debug)]
pub struct Qid {
    pub path: u64,
    pub vers: u32,
    pub typ: u8,
}

pub struct Walkqid {
    _clone: Arc<Chan>,
    _qids: [Qid],
}

pub struct Proc {}
