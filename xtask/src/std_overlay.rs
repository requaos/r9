//! The r9 std overlay (Phase 9, STD-01; the decision: Phase 9's D-01).
//!
//! r9's `std` is upstream `std` with a small overlay: thirty-three
//! exact-string edits to `std`'s files — each a `cfg_select!` arm or one
//! dependency line selecting an r9 backend, and the last five (plan 09-13)
//! a join's answer, a path's being absolute and a rendezvous channel's
//! packet — and the r9 files placed
//! path-for-path over a copy of the toolchain's `library/` tree
//! (`sys/src/libstd_r9/overlay/files/`).  cargo's `-Zbuild-std` takes its
//! sources from one place, the sysroot's `lib/rustlib/src/rust/library`, or
//! from `__CARGO_TESTS_ONLY_SRC_ROOT`; the overlay is applied to a copy and
//! that variable names it (`xtask::std_build`).
//!
//! Every edit is an exact-string replacement with its anchor counted: a
//! toolchain that moved under us fails by name, here, instead of
//! silently dropping an arm and compiling a std without it.  The test
//! `the_edits_apply_to_the_toolchains_own_sources` runs the edits against
//! the devshell's own sources, so `cargo xtask test` catches the drift.

use std::{
    fmt,
    fs,
    path::{Path, PathBuf},
};

/// One edit: in `file` (relative to `library/std/`), the exact `anchor`
/// becomes `replacement`.
#[derive(Debug)]
pub struct Edit {
    pub file: &'static str,
    pub anchor: &'static str,
    pub replacement: &'static str,
}

/// The edits: the nine of plan 09-01, as `09-RESEARCH.md` §1 records them,
/// the three of plan 09-07 (`std::fs`, and `std::io`'s two dispatches —
/// two of them in one file, around distinct anchors), and the two of plan
/// 09-08 (`std::thread`, and the thread-locals' guard — the key arm above
/// gained its `destroy_tls` with them), the five of plan 09-09 (`std::sync`'s
/// futex-shaped primitives), the one of plan 09-10 (`std::time`), and the
/// four of plan 09-11 (`std::process`, `std::io`'s pipes — and `std::env`'s
/// arm with the module its iterator lives in), and the two of plan 09-12
/// (`std::net`'s conversations, and the host's name), and the two of plan
/// 09-19 (`std::os::fd`, upstream's module declared for r9, and
/// `std::os::r9`, r9's own module declared beside upstream's `os::xous`),
/// and the five of plan 09-13 (`thread::lifecycle`'s join: a thread that
/// ended without its last step is answered from the kernel;
/// `Path::is_absolute`, false on r9 until the std's own suite asked it;
/// and `sync::mpmc::zero`'s three, a rendezvous channel's packet in the
/// heap the family shares, where upstream keeps it on the parked side's
/// stack — one the thread that comes later does not map on r9).
pub const EDITS: &[Edit] = &[
    // dlmalloc is a dependency of std for r9 (the allocator backend uses it).
    Edit {
        file: "Cargo.toml",
        anchor: "[target.'cfg(any(all(target_family = \"wasm\", target_os = \"unknown\"), target_os = \"xous\", target_os = \"vexos\", all(target_vendor = \"fortanix\", target_env = \"sgx\")))'.dependencies]",
        replacement: "[target.'cfg(any(all(target_family = \"wasm\", target_os = \"unknown\"), target_os = \"xous\", target_os = \"vexos\", target_os = \"r9\", all(target_vendor = \"fortanix\", target_env = \"sgx\")))'.dependencies]",
    },
    // r9's std is not `restricted_std`: a program writes no feature line for it.
    Edit {
        file: "build.rs",
        anchor: "        || target_os == \"vexos\"\n",
        replacement: "        || target_os == \"vexos\"\n        || target_os == \"r9\"\n",
    },
    // The platform layer.
    Edit {
        file: "src/sys/pal/mod.rs",
        anchor: "    _ => {\n        mod unsupported;\n        pub use self::unsupported::*;\n    }\n}",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use self::r9::*;\n    }\n    _ => {\n        mod unsupported;\n        pub use self::unsupported::*;\n    }\n}",
    },
    // The allocator.
    Edit {
        file: "src/sys/alloc/mod.rs",
        anchor: "    target_os = \"zkvm\" => {\n        mod zkvm;\n    }\n}",
        replacement: "    target_os = \"zkvm\" => {\n        mod zkvm;\n    }\n    target_os = \"r9\" => {\n        mod r9;\n        pub(crate) use r9::left_the_parent;\n    }\n}",
    },
    // io::Error.
    Edit {
        file: "src/sys/io/error/mod.rs",
        anchor: "    any(\n        target_os = \"vexos\",\n        target_family = \"wasm\",\n        target_os = \"zkvm\",\n    ) => {",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::*;\n    }\n    any(\n        target_os = \"vexos\",\n        target_family = \"wasm\",\n        target_os = \"zkvm\",\n    ) => {",
    },
    // Random bytes.
    Edit {
        file: "src/sys/random/mod.rs",
        anchor: "    _ => {}\n}",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::fill_bytes;\n    }\n    _ => {}\n}",
    },
    // Key-based thread-local storage.
    Edit {
        file: "src/sys/thread_local/mod.rs",
        anchor: "        _ => {}\n    }\n}",
        replacement: "        target_os = \"r9\" => {\n            mod racy;\n            mod r9;\n            pub(super) use racy::LazyKey;\n            pub(crate) use r9::{destroy_tls, reset};\n            pub(super) use r9::{Key, get, set};\n            use r9::{create, destroy};\n        }\n        _ => {}\n    }\n}",
    },
    // The thread-locals' guard (plan 09-08, STD-04): `std` is the only
    // runtime, so a thread's entry runs the destructors itself.
    Edit {
        file: "src/sys/thread_local/mod.rs",
        anchor: "        any(\n            target_os = \"hermit\",\n            target_os = \"xous\",\n        ) => {",
        replacement: "        any(\n            target_os = \"hermit\",\n            target_os = \"xous\",\n            target_os = \"r9\",\n        ) => {",
    },
    // The standard streams.
    Edit {
        file: "src/sys/stdio/mod.rs",
        anchor: "    _ => {\n        mod unsupported;\n        pub use unsupported::*;\n    }\n}",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::*;\n    }\n    _ => {\n        mod unsupported;\n        pub use unsupported::*;\n    }\n}",
    },
    // The file system (plan 09-07, STD-02).
    Edit {
        file: "src/sys/fs/mod.rs",
        anchor: "    target_os = \"vexos\" => {\n        mod vexos;\n        use vexos as imp;\n    }\n    _ => {\n        mod unsupported;\n        use unsupported as imp;\n    }\n}",
        replacement: "    target_os = \"vexos\" => {\n        mod vexos;\n        use vexos as imp;\n    }\n    target_os = \"r9\" => {\n        mod r9;\n        use r9 as imp;\n        pub(crate) use r9::resolved;\n        pub(crate) use r9::console_descriptor;\n    }\n    _ => {\n        mod unsupported;\n        use unsupported as imp;\n    }\n}",
    },
    // `IoSlice`: r9's reads and writes take one buffer a call, so the
    // slice-backed form upstream keeps for such targets is r9's arm too —
    // upstream's own file, by path (as `fs/vexos.rs` reuses `unsupported.rs`).
    Edit {
        file: "src/sys/io/mod.rs",
        anchor: "        target_os = \"uefi\" => {\n            mod uefi;\n            pub use uefi::*;\n        }\n        _ => {\n            mod unsupported;\n            pub use unsupported::*;\n        }\n    }\n}\n\nmod is_terminal {",
        replacement: "        target_os = \"uefi\" => {\n            mod uefi;\n            pub use uefi::*;\n        }\n        target_os = \"r9\" => {\n            #[path = \"unsupported.rs\"]\n            mod r9;\n            pub use r9::*;\n        }\n        _ => {\n            mod unsupported;\n            pub use unsupported::*;\n        }\n    }\n}\n\nmod is_terminal {",
    },
    // `IsTerminal`: the console by its name.
    Edit {
        file: "src/sys/io/mod.rs",
        anchor: "        target_os = \"motor\" => {\n            mod motor;\n            pub use motor::*;\n        }\n        _ => {\n            mod unsupported;\n            pub use unsupported::*;\n        }\n    }\n}\n\nmod kernel_copy;",
        replacement: "        target_os = \"motor\" => {\n            mod motor;\n            pub use motor::*;\n        }\n        target_os = \"r9\" => {\n            mod r9;\n            pub use r9::*;\n        }\n        _ => {\n            mod unsupported;\n            pub use unsupported::*;\n        }\n    }\n}\n\nmod kernel_copy;",
    },
    // Threads (plan 09-08, STD-04).
    Edit {
        file: "src/sys/thread/mod.rs",
        anchor: "        pub use unsupported::{current_os_id, set_name};\n    }\n    _ => {\n        mod unsupported;\n        pub use unsupported::{Thread, available_parallelism, current_os_id, set_name, sleep, yield_now, DEFAULT_MIN_STACK_SIZE};\n    }\n}",
        replacement: "        pub use unsupported::{current_os_id, set_name};\n    }\n    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::{Thread, available_parallelism, current_os_id, sleep, yield_now, DEFAULT_MIN_STACK_SIZE};\n\n        #[expect(dead_code)]\n        mod unsupported;\n        pub use unsupported::set_name;\n    }\n    _ => {\n        mod unsupported;\n        pub use unsupported::{Thread, available_parallelism, current_os_id, set_name, sleep, yield_now, DEFAULT_MIN_STACK_SIZE};\n    }\n}",
    },
    // The arguments.
    Edit {
        file: "src/sys/args/mod.rs",
        anchor: "    _ => {\n        mod unsupported;\n        pub use unsupported::*;\n    }\n}",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::*;\n    }\n    _ => {\n        mod unsupported;\n        pub use unsupported::*;\n    }\n}",
    },
    // The sync primitives (plan 09-09, STD-04): upstream's futex-shaped
    // Mutex, Condvar, RwLock, Once and Parker, over `pal/r9/futex.rs` —
    // the parking on the kernel's rendezvous.
    Edit {
        file: "src/sys/sync/mutex/mod.rs",
        anchor: "        target_os = \"hermit\",\n    ) => {\n        mod futex;\n        pub use futex::Mutex;",
        replacement: "        target_os = \"hermit\",\n        target_os = \"r9\",\n    ) => {\n        mod futex;\n        pub use futex::Mutex;",
    },
    Edit {
        file: "src/sys/sync/condvar/mod.rs",
        anchor: "        target_os = \"hermit\",\n    ) => {\n        mod futex;\n        pub use futex::Condvar;",
        replacement: "        target_os = \"hermit\",\n        target_os = \"r9\",\n    ) => {\n        mod futex;\n        pub use futex::Condvar;",
    },
    Edit {
        file: "src/sys/sync/rwlock/mod.rs",
        anchor: "       target_os = \"motor\",\n    ) => {\n        mod futex;\n        pub use futex::RwLock;",
        replacement: "       target_os = \"motor\",\n        target_os = \"r9\",\n    ) => {\n        mod futex;\n        pub use futex::RwLock;",
    },
    Edit {
        file: "src/sys/sync/once/mod.rs",
        anchor: "        target_os = \"hermit\",\n    ) => {\n        mod futex;\n        pub use futex::{Once, OnceState};",
        replacement: "        target_os = \"hermit\",\n        target_os = \"r9\",\n    ) => {\n        mod futex;\n        pub use futex::{Once, OnceState};",
    },
    Edit {
        file: "src/sys/sync/thread_parking/mod.rs",
        anchor: "        target_os = \"hermit\",\n    ) => {\n        mod futex;\n        pub use futex::Parker;",
        replacement: "        target_os = \"hermit\",\n        target_os = \"r9\",\n    ) => {\n        mod futex;\n        pub use futex::Parker;",
    },
    Edit {
        file: "src/sys/time/mod.rs",
        anchor: "cfg_select! {\n    target_os = \"hermit\" => {\n        mod hermit;\n        use hermit as imp;\n    }\n",
        replacement: "cfg_select! {\n    target_os = \"r9\" => {\n        mod r9;\n        use r9 as imp;\n    }\n    target_os = \"hermit\" => {\n        mod hermit;\n        use hermit as imp;\n    }\n",
    }, // Processes (plan 09-11, STD-05): a fork and an exec over the kernel's
    // own calls.  The arm is r9's own module, so `output` is r9's too (the
    // one `process/mod.rs` defines is for unix, windows and motor).
    Edit {
        file: "src/sys/process/mod.rs",
        anchor: "cfg_select! {\n    target_family = \"unix\" => {\n        mod unix;\n        use unix as imp;\n    }\n",
        replacement: "cfg_select! {\n    target_os = \"r9\" => {\n        mod r9;\n        use r9 as imp;\n    }\n    target_family = \"unix\" => {\n        mod unix;\n        use unix as imp;\n    }\n",
    },
    // Pipes.
    Edit {
        file: "src/sys/pipe/mod.rs",
        anchor: "    target_os = \"motor\" => {\n        mod motor;\n        pub use motor::{Pipe, pipe};\n    }\n",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::{Pipe, pipe};\n    }\n    target_os = \"motor\" => {\n        mod motor;\n        pub use motor::{Pipe, pipe};\n    }\n",
    },
    // The environment: r9's arm, and the module its iterator is
    // (`common`), which upstream compiles for the platforms that have one.
    Edit {
        file: "src/sys/env/mod.rs",
        anchor: "#[cfg(any(\n    target_family = \"unix\",\n    target_os = \"hermit\",\n",
        replacement: "#[cfg(any(\n    target_family = \"unix\",\n    target_os = \"r9\",\n    target_os = \"hermit\",\n",
    },
    Edit {
        file: "src/sys/env/mod.rs",
        anchor: "cfg_select! {\n    target_family = \"unix\" => {\n        mod unix;\n        pub use unix::*;\n    }\n",
        replacement: "cfg_select! {\n    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::*;\n    }\n    target_family = \"unix\" => {\n        mod unix;\n        pub use unix::*;\n    }\n",
    },
    // The network (plan 09-12, STD-03): TCP and UDP over the kernel's
    // conversations.
    Edit {
        file: "src/sys/net/connection/mod.rs",
        anchor: "    target_os = \"uefi\" => {\n        mod uefi;\n        pub use uefi::*;\n    }\n",
        replacement: "    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::*;\n    }\n    target_os = \"uefi\" => {\n        mod uefi;\n        pub use uefi::*;\n    }\n",
    },
    // The host's name.
    Edit {
        file: "src/sys/net/hostname/mod.rs",
        anchor: "    all(target_os = \"windows\", not(target_vendor = \"win7\")) => {\n        mod windows;\n        pub use windows::hostname;\n    }\n",
        replacement: "    all(target_os = \"windows\", not(target_vendor = \"win7\")) => {\n        mod windows;\n        pub use windows::hostname;\n    }\n    target_os = \"r9\" => {\n        mod r9;\n        pub use r9::hostname;\n    }\n",
    },
    // `std::os::fd` (plan 09-19): upstream declares the module for the
    // targets that have its `libc`; r9 declares it too, and its two halves
    // are the overlay's own files over r9's floors (overlay/files/std/src/os/fd).
    Edit {
        file: "src/os/mod.rs",
        anchor: "#[cfg(any(\n    unix,\n    target_os = \"hermit\",\n    target_os = \"trusty\",\n    target_os = \"wasi\",\n    target_os = \"motor\",\n    doc\n))]\npub mod fd;\n",
        replacement: "#[cfg(any(\n    unix,\n    target_os = \"hermit\",\n    target_os = \"trusty\",\n    target_os = \"wasi\",\n    target_os = \"motor\",\n    target_os = \"r9\",\n    doc\n))]\npub mod fd;\n",
    },
    // `std::os::r9` (plan 09-19): r9's own platform module, as upstream's
    // `os::xous` is xous's — declared for r9 alone, its file the overlay's
    // (overlay/files/std/src/os/r9): the name space, a service posted, the
    // two flags of an open, and the fork.
    Edit {
        file: "src/os/mod.rs",
        anchor: "#[cfg(target_os = \"xous\")]\npub mod xous;\n",
        replacement: "#[cfg(target_os = \"xous\")]\npub mod xous;\n\n#[cfg(target_os = \"r9\")]\npub mod r9;\n",
    },
    // The join (plan 09-13, STD-07): a thread of r9 may end without its
    // last step — a panic aborts it, a fault or a note kills it — and the
    // packet is never written.  The backend answers that from the kernel
    // (`waitstop`), the payload is the backend's, and the packet is not
    // read past that answer.  r9's arm alone: every other backend's join
    // is infallible, as this line was.
    Edit {
        file: "src/thread/lifecycle.rs",
        anchor: "    pub(super) fn join(mut self) -> Result<T> {\n        self.native.join();\n",
        replacement: "    pub(super) fn join(mut self) -> Result<T> {\n        #[cfg(target_os = \"r9\")]\n        // A thread of r9 may end without its last step: the backend answers\n        // that from the kernel, and the packet was never written.\n        if let Err(payload) = self.native.join() {\n            return Err(payload);\n        }\n        #[cfg(not(target_os = \"r9\"))]\n        self.native.join();\n",
    },
    // A path is absolute by its root alone (plan 09-13, the std's own
    // suite): upstream's `sys/path/unix.rs` keeps a list of the targets
    // that take it without the unix family — hermit, wasi, motor — and
    // r9, which comes to it through the path module's last arm, was not
    // on it.  So every r9 path answered `is_absolute()` false, held to a
    // window's rule: a root and a prefix.
    Edit {
        file: "src/sys/path/unix.rs",
        anchor: "    if cfg!(any(unix, target_os = \"hermit\", target_os = \"wasi\", target_os = \"motor\")) {\n",
        replacement: "    if cfg!(any(unix, target_os = \"hermit\", target_os = \"wasi\", target_os = \"motor\", target_os = \"r9\")) {\n",
    },
    // A channel of capacity zero (plan 09-13, STD-07): upstream's
    // rendezvous channel (`sync::mpmc::zero`) passes each message in a
    // packet the side that parks first offers — on its own stack — and
    // the side that comes later writes the message into it or reads it
    // out.  A thread of r9 maps its own stack and its spawner's
    // (`sys/pal/r9/rt.rs`, `RFSTACK`), not another thread's: the spawner's
    // receive from a sender already parked, or its send to a receiver
    // already parked, was a fault (`unresolvable address`), and between
    // two sibling threads the one that came later faulted and the parked
    // one, woken into a hand-over that never came, span for good.  The
    // three put the packet in the heap, which the family shares; the
    // field keeps its one meaning — the parked side frees the packet once
    // the other is done with it.
    Edit {
        file: "src/sync/mpmc/zero.rs",
        anchor: "    /// Creates an empty packet on the stack.\n    fn empty_on_stack() -> Packet<T> {\n        Packet { on_stack: true, ready: AtomicBool::new(false), msg: UnsafeCell::new(None) }\n    }\n\n    /// Creates a packet on the stack, containing a message.\n    fn message_on_stack(msg: T) -> Packet<T> {\n        Packet { on_stack: true, ready: AtomicBool::new(false), msg: UnsafeCell::new(Some(msg)) }\n    }\n",
        replacement: "    // r9: a thread maps its own stack and its spawner's, not another\n    // thread's, and this packet is the other side's to reach — the message\n    // written into a parked receive, or read out of a parked send.  So it\n    // is in the heap, which the threads of one program share there, and\n    // `on_stack` keeps its one meaning: the parked side frees the packet\n    // once the other is done with it.\n    /// Creates an empty packet.\n    fn empty_on_heap() -> Box<Packet<T>> {\n        Box::new(Packet {\n            on_stack: true,\n            ready: AtomicBool::new(false),\n            msg: UnsafeCell::new(None),\n        })\n    }\n\n    /// Creates a packet containing a message.\n    fn message_on_heap(msg: T) -> Box<Packet<T>> {\n        Box::new(Packet {\n            on_stack: true,\n            ready: AtomicBool::new(false),\n            msg: UnsafeCell::new(Some(msg)),\n        })\n    }\n",
    },
    Edit {
        file: "src/sync/mpmc/zero.rs",
        anchor: "            let mut packet = Packet::<T>::message_on_stack(msg);\n            inner.senders.register_with_packet(oper, (&raw mut packet) as *mut (), cx);\n",
        replacement: "            // r9: in the heap the family shares (`Packet`).\n            let mut packet = Packet::<T>::message_on_heap(msg);\n            inner.senders.register_with_packet(oper, (&raw mut *packet) as *mut (), cx);\n",
    },
    Edit {
        file: "src/sync/mpmc/zero.rs",
        anchor: "            let mut packet = Packet::<T>::empty_on_stack();\n            inner.receivers.register_with_packet(oper, (&raw mut packet) as *mut (), cx);\n",
        replacement: "            // r9: in the heap the family shares (`Packet`).\n            let mut packet = Packet::<T>::empty_on_heap();\n            inner.receivers.register_with_packet(oper, (&raw mut *packet) as *mut (), cx);\n",
    },
];

/// The edits of upstream's own tests (plan 09-13, STD-07), applied to the
/// same copy as the std's when the upstream targets are built
/// (`std_upstream`).  They are as few as the tree's rules and the target
/// make them, each recorded, and nothing of a test's meaning is changed:
///
/// * `rand` and `rand_xorshift` are crates of the registry, and the tree
///   builds none (TESTING.md): the three files that draw a random number
///   draw one from a xorshift that `tests/common/mod.rs` now holds —
///   seeded as upstream's seed is, by the caller's location through the
///   hash map's random keys — with the asks the tests make of it;
/// * `lazy_lock_deref_mut_panic` catches its first panic to poison the
///   lock and expects the second: under a profile that aborts the first
///   ends the test's process, so it takes the ignore its two neighbours
///   carry (`not(panic = "unwind")`), and it is counted, never failed.
///
/// Every anchor is counted as `EDITS`' are.
pub const TEST_EDITS: &[Edit] = &[
    Edit {
        file: "tests/common/mod.rs",
        anchor: "use std::{env, fs, thread};\n\nuse rand::RngCore;\n",
        replacement: "use std::{env, fs, thread};\n",
    },
    Edit {
        file: "tests/common/mod.rs",
        anchor: "/// Copied from `std::test_helpers::test_rng`, since these tests rely on the\n/// seed not being the same for every RNG invocation too.\n#[track_caller]\npub(crate) fn test_rng() -> rand_xorshift::XorShiftRng {\n    use core::hash::{BuildHasher, Hash, Hasher};\n    let mut hasher = std::hash::RandomState::new().build_hasher();\n    core::panic::Location::caller().hash(&mut hasher);\n    let hc64 = hasher.finish();\n    let seed_vec = hc64.to_le_bytes().into_iter().chain(0u8..8).collect::<Vec<u8>>();\n    let seed: [u8; 16] = seed_vec.as_slice().try_into().unwrap();\n    rand::SeedableRng::from_seed(seed)\n}\n",
        replacement: "/// r9's stand-in for `rand`'s (the tree builds no crate of the registry):\n/// a xorshift64* seeded by the caller's location through the hash map's\n/// random keys.  The tests want a seed that differs from call to call.\n#[track_caller]\npub(crate) fn test_rng() -> Rng {\n    use core::hash::{BuildHasher, Hash, Hasher};\n    let mut hasher = std::hash::RandomState::new().build_hasher();\n    core::panic::Location::caller().hash(&mut hasher);\n    Rng(hasher.finish() | 1)\n}\n\n/// The stand-in: what the tests ask of a `rand::Rng`.\npub(crate) struct Rng(u64);\n\nimpl Rng {\n    fn next_u64(&mut self) -> u64 {\n        let mut x = self.0;\n        x ^= x >> 12;\n        x ^= x << 25;\n        x ^= x >> 27;\n        self.0 = x;\n        x.wrapping_mul(0x2545_F491_4F6C_DD1D)\n    }\n\n    pub(crate) fn next_u32(&mut self) -> u32 {\n        (self.next_u64() >> 32) as u32\n    }\n\n    pub(crate) fn random_bool(&mut self, probability: f64) -> bool {\n        (self.next_u64() as f64 / u64::MAX as f64) < probability\n    }\n\n    /// A number under `n`.\n    pub(crate) fn index(&mut self, n: usize) -> usize {\n        (self.next_u64() % n as u64) as usize\n    }\n}\n",
    },
    Edit {
        file: "tests/env_modify.rs",
        anchor: "use std::ffi::{OsStr, OsString};\n\nuse rand::distr::{Alphanumeric, SampleString};\n",
        replacement: "use std::ffi::{OsStr, OsString};\n",
    },
    Edit {
        file: "tests/env_modify.rs",
        anchor: "    let n = format!(\"TEST{}\", Alphanumeric.sample_string(&mut test_rng(), 10));\n",
        replacement: "    // rand's `Alphanumeric`, the same 62 letters (the tree builds no crate\n    // of the registry).\n    const ALPHANUMERIC: &[u8] = b\"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789\";\n    let mut rng = test_rng();\n    let name: String = (0..10).map(|_| ALPHANUMERIC[rng.index(ALPHANUMERIC.len())] as char).collect();\n    let n = format!(\"TEST{name}\");\n",
    },
    Edit {
        file: "tests/sync/rwlock.rs",
        anchor: "use std::{hint, mem, thread};\n\nuse rand::Rng;\n",
        replacement: "use std::{hint, mem, thread};\n",
    },
    Edit {
        file: "tests/sync/lazy_lock.rs",
        anchor: "#[test]\n#[should_panic(expected = \"LazyLock instance has previously been poisoned\")]\nfn lazy_lock_deref_mut_panic() {\n",
        replacement: "#[test]\n#[cfg_attr(not(panic = \"unwind\"), ignore = \"test requires unwinding support\")]\n#[should_panic(expected = \"LazyLock instance has previously been poisoned\")]\nfn lazy_lock_deref_mut_panic() {\n",
    },
];

/// An edit whose anchor was not found exactly once.
#[derive(Debug, PartialEq, Eq)]
pub struct AnchorError {
    pub file: String,
    pub found: usize,
}

impl fmt::Display for AnchorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "std overlay: {}: the anchor was found {} times, want exactly 1 — the toolchain's \
             std moved under the overlay (phase 9's plans re-anchor it)",
            self.file, self.found
        )
    }
}

impl std::error::Error for AnchorError {}

/// Where the toolchain keeps the sources `-Zbuild-std` reads.
pub fn library_src(sysroot: &Path) -> PathBuf {
    sysroot.join("lib/rustlib/src/rust/library")
}

/// Apply the edits to the `library/std/` under `dst` (a copy).  A
/// file that already holds an edit's result is left alone, so a copy made
/// over an earlier one keeps what cargo has built.
pub fn apply_edits(dst: &Path) -> Result<(), AnchorError> {
    apply_list(dst, EDITS)
}

fn apply_list(dst: &Path, edits: &[Edit]) -> Result<(), AnchorError> {
    for edit in edits {
        let path = dst.join("std").join(edit.file);
        let text = fs::read_to_string(&path).map_err(|e| AnchorError {
            file: format!("{}: cannot read it ({e})", edit.file),
            found: 0,
        })?;
        // An edited file whose text is already what this edit makes of
        // its anchor was overlaid before: the anchor is gone.  Written
        // only when the text changes, so an unchanged std stays built.
        if text.contains(edit.replacement) && !text.contains(edit.anchor) {
            continue;
        }
        let found = text.matches(edit.anchor).count();
        if found != 1 {
            return Err(AnchorError { file: edit.file.to_string(), found });
        }
        let edited = text.replacen(edit.anchor, edit.replacement, 1);
        fs::write(&path, edited).map_err(|e| AnchorError {
            file: format!("{}: cannot write it ({e})", edit.file),
            found: 1,
        })?;
    }
    Ok(())
}

/// Place the overlay's files over the `library/` tree at `dst`: what is
/// `overlay_files/std/…` lands at `dst/std/…`.
pub fn place_files(dst: &Path, overlay_files: &Path) -> std::io::Result<()> {
    copy_tree(overlay_files, dst)
        .map_err(|e| std::io::Error::new(e.kind(), format!("the overlay's files: {e}")))
}

/// Copy `src` to `dst`, following symlinks (the toolchain's `library/` is a
/// symlink farm into the `rust-src` component) and making everything
/// writable (the store's copies are read-only).
pub fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = fs::metadata(src)?;
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        make_writable(dst, true)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src, dst)?;
        make_writable(dst, false)?;
        // The source's modification time, so an unchanged std is not rebuilt.
        fs::OpenOptions::new()
            .write(true)
            .open(dst)?
            .set_modified(meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH))?;
        Ok(())
    }
}

#[cfg(unix)]
fn make_writable(path: &Path, dir: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(if dir { 0o755 } else { 0o644 }))
}

#[cfg(not(unix))]
fn make_writable(_path: &Path, _dir: bool) -> std::io::Result<()> {
    Ok(())
}

/// Remove a tree made by `copy_tree` (the store's read-only bits would
/// stop a plain remove_dir_all).
pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    relax(path)?;
    fs::remove_dir_all(path)
}

#[cfg(unix)]
fn relax(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // A directory must be writable to remove what is in it.
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    if fs::metadata(path)?.is_dir() {
        for entry in fs::read_dir(path)? {
            relax(&entry?.path())?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn relax(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The whole overlay over a fresh copy: `src` (the toolchain's `library/`)
/// is copied to `dst`, the edits applied, the files placed.
pub fn apply(src: &Path, dst: &Path, overlay_files: &Path) -> Result<(), Box<dyn std::error::Error>> {
    remove_tree(dst)?;
    copy_tree(src, dst)?;
    apply_edits(dst)?;
    // Upstream's own tests, the same copy (plan 09-13): `std_upstream`
    // builds its targets from it.
    apply_test_edits(dst)?;
    place_files(dst, overlay_files)?;
    Ok(())
}

/// `apply_edits`, of the tests' own (`TEST_EDITS`).
pub fn apply_test_edits(dst: &Path) -> Result<(), AnchorError> {
    apply_list(dst, TEST_EDITS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("r9-std-overlay-{name}-{}", std::process::id()));
        let _ = remove_tree(&dir);
        fs::create_dir_all(dir.join("std")).unwrap();
        dir
    }

    /// A tree whose every edited file holds its anchors once each, between
    /// two other lines.
    fn tree_with_anchors(name: &str) -> PathBuf {
        let dir = temp_tree(name);
        for edit in EDITS {
            let path = dir.join("std").join(edit.file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let anchors =
                EDITS.iter().filter(|e| e.file == edit.file).map(|e| e.anchor).collect::<Vec<_>>();
            fs::write(&path, format!("before\n{}after\n", anchors.join("between\n"))).unwrap();
        }
        dir
    }

    #[test]
    fn every_edit_applies_to_a_tree_holding_its_anchors() {
        let dir = tree_with_anchors("applies");
        apply_edits(&dir).unwrap();
        for edit in EDITS {
            let text = fs::read_to_string(dir.join("std").join(edit.file)).unwrap();
            assert!(text.contains(edit.replacement), "{} lacks its replacement", edit.file);
            assert!(text.starts_with("before\n") && text.ends_with("after\n"), "{}: the rest moved", edit.file);
        }
        remove_tree(&dir).unwrap();
    }

    #[test]
    fn an_anchor_missing_or_twice_is_named() {
        let dir = tree_with_anchors("missing");
        let first = &EDITS[0];
        let path = dir.join("std").join(first.file);
        // Twice.
        fs::write(&path, format!("{}{}", first.anchor, first.anchor)).unwrap();
        assert_eq!(apply_edits(&dir), Err(AnchorError { file: first.file.to_string(), found: 2 }));
        // Missing.
        fs::write(&path, "something else").unwrap();
        assert_eq!(apply_edits(&dir), Err(AnchorError { file: first.file.to_string(), found: 0 }));
        // Absent.
        fs::remove_file(&path).unwrap();
        let err = apply_edits(&dir).unwrap_err();
        assert!(err.file.starts_with(first.file) && err.file.contains("cannot read"), "{err}");
        remove_tree(&dir).unwrap();
    }

    #[test]
    fn the_edits_are_the_plans() {
        // Plan 09-01's nine, plan 09-07's three, plan 09-08's two, plan
        // 09-09's five, plan 09-10's one, plan 09-11's four, plan 09-12's
        // two, plan 09-19's two, and plan 09-13's five.
        assert_eq!(EDITS.len(), 33);
        assert!(EDITS.iter().all(|e| e.replacement.contains("r9")));
        // No anchor is inside another edit's anchor of the same file, and
        // none contains a replacement there: every edit still finds its
        // anchor exactly once after the others of its file were applied.
        for (i, a) in EDITS.iter().enumerate() {
            for (j, b) in EDITS.iter().enumerate() {
                if i != j && a.file == b.file {
                    assert!(
                        !a.anchor.contains(b.anchor) && !b.anchor.contains(a.anchor),
                        "{}: two anchors of one file overlap",
                        a.file
                    );
                    assert!(
                        !a.anchor.contains(&b.replacement),
                        "{}: an anchor contains another edit's result",
                        a.file
                    );
                }
            }
        }
    }

    #[test]
    fn the_overlay_files_are_where_the_tree_expects_them() {
        let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sys/src/libstd_r9/overlay/files");
        for rel in [
            "std/src/sys/pal/r9/mod.rs",
            "std/src/sys/pal/r9/raw.rs",
            "std/src/sys/pal/r9/rt.rs",
            "std/src/sys/alloc/r9.rs",
            "std/src/sys/io/error/r9.rs",
            "std/src/sys/io/is_terminal/r9.rs",
            "std/src/sys/random/r9.rs",
            "std/src/sys/thread_local/key/r9.rs",
            "std/src/sys/thread/r9.rs",
            "std/src/sys/stdio/r9.rs",
            "std/src/sys/args/r9.rs",
            "std/src/sys/fs/r9.rs",
            "std/src/sys/pal/r9/futex.rs",
            "std/src/sys/pal/r9/waiters.rs",
            "std/src/sys/pal/r9/family.rs",
            "std/src/sys/time/r9.rs",
            "std/src/sys/process/r9.rs",
            "std/src/sys/process/r9/waitmsg.rs",
            "std/src/sys/pipe/r9.rs",
            "std/src/sys/env/r9.rs",
            "std/src/sys/net/connection/r9.rs",
            "std/src/sys/net/hostname/r9.rs",
        ] {
            assert!(files.join(rel).is_file(), "the overlay lacks {rel}");
        }
    }

    /// The drift guard: the edits against the devshell's own sources.
    /// Skipped, by name, where no rustc is on the PATH.
    #[test]
    fn the_edits_apply_to_the_toolchains_own_sources() {
        let Ok(output) = std::process::Command::new("rustc").arg("--print").arg("sysroot").output()
        else {
            eprintln!("the_edits_apply_to_the_toolchains_own_sources: no rustc on the PATH; skipped");
            return;
        };
        assert!(output.status.success());
        let sysroot = String::from_utf8(output.stdout).unwrap();
        let src = library_src(Path::new(sysroot.trim()));
        if !src.join("std/Cargo.toml").exists() {
            eprintln!("the_edits_apply_to_the_toolchains_own_sources: no rust-src in {src:?}; skipped");
            return;
        }
        // Only the edited files are copied: the whole tree is 48 MiB.
        let dir = temp_tree("toolchain");
        for edit in EDITS {
            let from = src.join("std").join(edit.file);
            let to = dir.join("std").join(edit.file);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(&from, &to).unwrap();
            // fs::copy keeps the store's read-only mode; the edits write.
            make_writable(&to, false).unwrap();
        }
        apply_edits(&dir).expect("the toolchain's std moved under the overlay");
        remove_tree(&dir).unwrap();
    }

    /// The rendezvous channel's packet is the heap's (plan 09-13): the
    /// three edits of `zero.rs` on the toolchain's own file — both
    /// constructors hand out a `Box`, both registrations offer the packet's
    /// own address, and the parked side still frees it (`on_stack`).
    #[test]
    fn the_zero_channel_s_packet_is_the_heap_s() {
        let Ok(output) = std::process::Command::new("rustc").arg("--print").arg("sysroot").output()
        else {
            eprintln!("the_zero_channel_s_packet_is_the_heap_s: no rustc on the PATH; skipped");
            return;
        };
        assert!(output.status.success());
        let sysroot = String::from_utf8(output.stdout).unwrap();
        let src = library_src(Path::new(sysroot.trim()));
        if !src.join("std/src/sync/mpmc/zero.rs").exists() {
            eprintln!("the_zero_channel_s_packet_is_the_heap_s: no rust-src in {src:?}; skipped");
            return;
        }
        let dir = temp_tree("zero");
        for edit in EDITS {
            let to = dir.join("std").join(edit.file);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(src.join("std").join(edit.file), &to).unwrap();
            make_writable(&to, false).unwrap();
        }
        apply_edits(&dir).expect("the toolchain's std moved under the overlay");
        let now = fs::read_to_string(dir.join("std/src/sync/mpmc/zero.rs")).unwrap();
        assert!(now.contains("fn empty_on_heap() -> Box<Packet<T>>"), "{now}");
        assert!(now.contains("fn message_on_heap(msg: T) -> Box<Packet<T>>"), "{now}");
        assert_eq!(now.matches("(&raw mut *packet) as *mut ()").count(), 2, "{now}");
        assert!(!now.contains("_on_stack("), "{now}");
        assert_eq!(now.matches("on_stack: true").count(), 2, "{now}");
        remove_tree(&dir).unwrap();
    }

    /// The tests' edits against the toolchain's own test files: each
    /// anchor exactly once, and the whole of every edited file as its
    /// edits make of the original.
    #[test]
    fn the_test_edits_apply_to_the_toolchains_own_tests() {
        let Ok(output) = std::process::Command::new("rustc").arg("--print").arg("sysroot").output()
        else {
            eprintln!(
                "the_test_edits_apply_to_the_toolchains_own_tests: no rustc on the PATH; skipped"
            );
            return;
        };
        assert!(output.status.success());
        let sysroot = String::from_utf8(output.stdout).unwrap();
        let src = library_src(Path::new(sysroot.trim()));
        if !src.join("std/tests/common/mod.rs").exists() {
            eprintln!(
                "the_test_edits_apply_to_the_toolchains_own_tests: no rust-src in {src:?}; skipped"
            );
            return;
        }
        let dir = temp_tree("tests");
        let mut files = Vec::new();
        for edit in TEST_EDITS {
            if files.contains(&edit.file) {
                continue;
            }
            files.push(edit.file);
            let to = dir.join("std").join(edit.file);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(src.join("std").join(edit.file), &to).unwrap();
            make_writable(&to, false).unwrap();
        }
        apply_test_edits(&dir).expect("the toolchain's tests moved under the edits");
        for file in files {
            let was = fs::read_to_string(src.join("std").join(file)).unwrap();
            let mut made = was.clone();
            for edit in TEST_EDITS.iter().filter(|e| e.file == file) {
                assert_eq!(was.matches(edit.anchor).count(), 1, "{file}: the anchor");
                made = made.replacen(edit.anchor, edit.replacement, 1);
            }
            let now = fs::read_to_string(dir.join("std").join(file)).unwrap();
            assert_eq!(now, made, "{file}");
        }
        // Nothing of the registry is used where one was (a doc comment may
        // still name what stood in).
        let common = fs::read_to_string(dir.join("std/tests/common/mod.rs")).unwrap();
        assert!(!common.contains("use rand") && !common.contains("rand_xorshift"), "{common}");
        remove_tree(&dir).unwrap();
    }

    /// The list is the plan's: six, in four files, all under `tests/`, and
    /// none brings a crate in.  A second pass over an edited tree changes
    /// nothing.
    #[test]
    fn the_test_edits_are_the_plans() {
        assert_eq!(TEST_EDITS.len(), 6);
        assert_eq!(TEST_EDITS.iter().filter(|e| e.file == "tests/common/mod.rs").count(), 2);
        assert_eq!(TEST_EDITS.iter().filter(|e| e.file == "tests/env_modify.rs").count(), 2);
        assert!(TEST_EDITS.iter().all(|e| e.file.starts_with("tests/")));
        assert!(TEST_EDITS.iter().all(|e| !e.replacement.contains("use rand")));
        assert!(TEST_EDITS.iter().all(|e| !EDITS.iter().any(|s| s.file == e.file)));
        let dir = temp_tree("tests-again");
        for edit in TEST_EDITS {
            let path = dir.join("std").join(edit.file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let anchors = TEST_EDITS
                .iter()
                .filter(|e| e.file == edit.file)
                .map(|e| e.anchor)
                .collect::<Vec<_>>();
            fs::write(&path, format!("before\n{}after\n", anchors.join("between\n"))).unwrap();
        }
        apply_test_edits(&dir).unwrap();
        let once: Vec<_> = TEST_EDITS
            .iter()
            .map(|e| (e.file, fs::read_to_string(dir.join("std").join(e.file)).unwrap()))
            .collect();
        apply_test_edits(&dir).unwrap();
        for (file, text) in once {
            let again = fs::read_to_string(dir.join("std").join(file)).unwrap();
            assert_eq!(again, text, "{file} changed on the second pass");
        }
        remove_tree(&dir).unwrap();
    }

    #[test]
    fn copy_tree_follows_symlinks_and_writes_writable() {
        let dir = temp_tree("copy");
        let src = dir.join("src");
        let real = dir.join("real");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("file"), b"bytes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, src.join("link-dir")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(real.join("file"), src.join("link-file")).unwrap();
        let dst = dir.join("dst");
        copy_tree(&src, &dst).unwrap();
        assert_eq!(fs::read(dst.join("link-dir/file")).unwrap(), b"bytes");
        assert_eq!(fs::read(dst.join("link-file")).unwrap(), b"bytes");
        assert!(!fs::symlink_metadata(dst.join("link-file")).unwrap().file_type().is_symlink());
        fs::write(dst.join("link-file"), b"again").unwrap();
        remove_tree(&dir).unwrap();
    }
}
