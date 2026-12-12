//! Deterministic generator for r9's APEX syscall surface.
//!
//! The input is Harvey's `sys/src/libc/9syscall/sys.h`.  The outputs are a
//! C header of syscall numbers and one assembly stub file per r9 target.
//! The wire form is r9's, not Harvey's: x86_64 carries the number in `BP`
//! and arguments at `SP+8` upward; aarch64 carries it in `x0` and
//! arguments at `SP+8` upward.  Both traps return in the result register.
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The frozen Harvey table, 0..54.  `sys.h` is the source of truth; this
/// copy makes a corrupt or substituted header a loud error, not a silent
/// fork.
pub const HARVEY_SYS_H: &[(&str, u64)] = &[
    ("SYSR1", 0),
    ("_ERRSTR", 1),
    ("BIND", 2),
    ("CHDIR", 3),
    ("CLOSE", 4),
    ("DUP", 5),
    ("ALARM", 6),
    ("EXEC", 7),
    ("EXITS", 8),
    ("_FSESSION", 9),
    ("FAUTH", 10),
    ("_FSTAT", 11),
    ("SEGBRK", 12),
    ("_MOUNT", 13),
    ("OPEN", 14),
    ("_READ", 15),
    ("OSEEK", 16),
    ("SLEEP", 17),
    ("_STAT", 18),
    ("RFORK", 19),
    ("_WRITE", 20),
    ("PIPE", 21),
    ("CREATE", 22),
    ("FD2PATH", 23),
    ("BRK_", 24),
    ("REMOVE", 25),
    ("_WSTAT", 26),
    ("_FWSTAT", 27),
    ("NOTIFY", 28),
    ("NOTED", 29),
    ("SEGATTACH", 30),
    ("SEGDETACH", 31),
    ("SEGFREE", 32),
    ("SEGFLUSH", 33),
    ("RENDEZVOUS", 34),
    ("UNMOUNT", 35),
    ("_WAIT", 36),
    ("SEMACQUIRE", 37),
    ("SEMRELEASE", 38),
    ("SEEK", 39),
    ("FVERSION", 40),
    ("ERRSTR", 41),
    ("STAT", 42),
    ("FSTAT", 43),
    ("WSTAT", 44),
    ("FWSTAT", 45),
    ("MOUNT", 46),
    ("AWAIT", 47),
    ("PREAD", 50),
    ("PWRITE", 51),
    ("TSEMACQUIRE", 52),
    ("NSEC", 53),
    ("NMOUNT", 54),
];

/// One syscall the r9 kernel dispatches (the members of `DISPATCH` in
/// `x86_64/src/syscall.rs` and `aarch64/src/syscall.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stub {
    /// Harvey's `sys.h` name.
    pub sys_name: &'static str,
    /// The emitted assembly symbol.
    pub symbol: &'static str,
    /// Wire arguments (all fit in r9's five stack slots).
    pub arity: u8,
    /// C declaration; the assembly symbol is the same ABI.
    pub declaration: &'static str,
    /// One-line note emitted above the stub.
    pub note: &'static str,
}

pub const STUBS: &[Stub] = &[
    Stub {
        sys_name: "BIND",
        symbol: "r9_bind",
        arity: 3,
        declaration: "long r9_bind(const char *src, const char *old, long flag);",
        note: "name space: bind a source over a mount point; r9_bind avoids APEX's socket bind",
    },
    Stub {
        sys_name: "CHDIR",
        symbol: "chdir",
        arity: 1,
        declaration: "long chdir(const char *path);",
        note: "name space: set the working directory",
    },
    Stub {
        sys_name: "CLOSE",
        symbol: "close",
        arity: 1,
        declaration: "long close(long fd);",
        note: "descriptor: close",
    },
    Stub {
        sys_name: "DUP",
        symbol: "dup",
        arity: 2,
        declaration: "long dup(long oldfd, long newfd);",
        note: "descriptor: duplicate; newfd -1 asks for the lowest free slot",
    },
    Stub {
        sys_name: "ALARM",
        symbol: "alarm",
        arity: 1,
        declaration: "long alarm(unsigned long ms);",
        note: "timer: arm an alarm in milliseconds",
    },
    Stub {
        sys_name: "EXEC",
        symbol: "exec",
        arity: 2,
        declaration: "long exec(const char *path, char *const argv[]);",
        note: "process: replace this image; argv is a NULL-terminated array",
    },
    Stub {
        sys_name: "EXITS",
        symbol: "_exits",
        arity: 1,
        declaration: "void _exits(const char *msg) R9_NORETURN;",
        note: "process: exit with a Plan 9 message; never returns",
    },
    Stub {
        sys_name: "OPEN",
        symbol: "open",
        arity: 2,
        declaration: "long open(const char *path, long mode);",
        note: "name space: open a path",
    },
    Stub {
        sys_name: "SLEEP",
        symbol: "sleep",
        arity: 1,
        declaration: "long sleep(unsigned long ms);",
        note: "timer: sleep in milliseconds; 0 yields",
    },
    Stub {
        sys_name: "RFORK",
        symbol: "rfork",
        arity: 1,
        declaration: "long rfork(long flags);",
        note: "process: rfork; r9 adds RFNOLEGACY (1<<18) and RFSTACK (1<<19)",
    },
    Stub {
        sys_name: "PIPE",
        symbol: "pipe",
        arity: 1,
        declaration: "long pipe(int *fds);",
        note: "descriptor: make a pipe, two 32-bit descriptors through fds",
    },
    Stub {
        sys_name: "CREATE",
        symbol: "create",
        arity: 3,
        declaration: "long create(const char *path, long mode, unsigned long perm);",
        note: "name space: create or open a path",
    },
    Stub {
        sys_name: "FD2PATH",
        symbol: "fd2path",
        arity: 3,
        declaration: "long fd2path(long fd, char *buf, long nbuf);",
        note: "descriptor: write the descriptor's path into buf",
    },
    Stub {
        sys_name: "BRK_",
        symbol: "brk_",
        arity: 1,
        declaration: "long brk_(void *addr);",
        note: "memory: set the break; sbrk is the runtime's arithmetic",
    },
    Stub {
        sys_name: "REMOVE",
        symbol: "remove",
        arity: 1,
        declaration: "long remove(const char *path);",
        note: "name space: remove a file or empty directory",
    },
    Stub {
        sys_name: "_WSTAT",
        symbol: "_wstat",
        arity: 3,
        declaration: "long _wstat(const char *path, const unsigned char *stat, long nstat);",
        note: "name space: the retired name-based wstat slot (26)",
    },
    Stub {
        sys_name: "_FWSTAT",
        symbol: "_fwstat",
        arity: 3,
        declaration: "long _fwstat(long fd, const unsigned char *stat, long nstat);",
        note: "name space: the retired fd-based wstat slot (27)",
    },
    Stub {
        sys_name: "NOTIFY",
        symbol: "notify",
        arity: 1,
        declaration: "long notify(void (*handler)(void *, char *));",
        note: "notes: hand this process's notes to a handler",
    },
    Stub {
        sys_name: "NOTED",
        symbol: "noted",
        arity: 1,
        declaration: "long noted(long action);",
        note: "notes: NCONT, NDFLT, NSAVE or NRSTR",
    },
    Stub {
        sys_name: "SEGATTACH",
        symbol: "r9_segattach",
        arity: 5,
        declaration:
            "void *r9_segattach(long attr, const char *class, void *va, unsigned long len, long fd);",
        note: "memory: r9's five-argument segattach; len is a full 64-bit slot, fd -1 for anonymous classes",
    },
    Stub {
        sys_name: "SEGDETACH",
        symbol: "segdetach",
        arity: 1,
        declaration: "long segdetach(void *addr);",
        note: "memory: detach the segment containing addr",
    },
    Stub {
        sys_name: "SEGFREE",
        symbol: "segfree",
        arity: 2,
        declaration: "long segfree(void *va, unsigned long len);",
        note: "memory: release frames in a span; the range stays valid and zero-filled",
    },
    Stub {
        sys_name: "RENDEZVOUS",
        symbol: "rendezvous",
        arity: 2,
        declaration: "void *rendezvous(void *tag, void *value);",
        note: "synchronisation: r9's rendezvous",
    },
    Stub {
        sys_name: "UNMOUNT",
        symbol: "unmount",
        arity: 2,
        declaration: "long unmount(const char *src, const char *old);",
        note: "name space: unmount; a NULL src takes everything at old",
    },
    Stub {
        sys_name: "SEMACQUIRE",
        symbol: "semacquire",
        arity: 2,
        declaration: "long semacquire(long *addr, long block);",
        note: "synchronisation: acquire a semaphore word",
    },
    Stub {
        sys_name: "SEMRELEASE",
        symbol: "semrelease",
        arity: 2,
        declaration: "long semrelease(long *addr, long delta);",
        note: "synchronisation: release a semaphore word",
    },
    Stub {
        sys_name: "SEEK",
        symbol: "r9_seek",
        arity: 4,
        declaration: "long r9_seek(unsigned long *rv, long fd, long off, long base);",
        note: "descriptor: r9's four-argument seek; the new offset is written through rv",
    },
    Stub {
        sys_name: "FVERSION",
        symbol: "fversion",
        arity: 4,
        declaration: "long fversion(long fd, unsigned long msize, char *version, long nversion);",
        note: "9P: negotiate a conversation's version",
    },
    Stub {
        sys_name: "ERRSTR",
        symbol: "errstr",
        arity: 2,
        declaration: "long errstr(char *buf, long nbuf);",
        note: "errors: swap the process's error string with buf",
    },
    Stub {
        sys_name: "STAT",
        symbol: "stat",
        arity: 3,
        declaration: "long stat(const char *path, unsigned char *buf, long nbuf);",
        note: "name space: write a stat(5) record",
    },
    Stub {
        sys_name: "FSTAT",
        symbol: "fstat",
        arity: 3,
        declaration: "long fstat(long fd, unsigned char *buf, long nbuf);",
        note: "descriptor: write a stat(5) record",
    },
    Stub {
        sys_name: "WSTAT",
        symbol: "wstat",
        arity: 3,
        declaration: "long wstat(const char *path, const unsigned char *stat, long nstat);",
        note: "name space: apply a stat(5) record",
    },
    Stub {
        sys_name: "FWSTAT",
        symbol: "fwstat",
        arity: 3,
        declaration: "long fwstat(long fd, const unsigned char *stat, long nstat);",
        note: "descriptor: apply a stat(5) record",
    },
    Stub {
        sys_name: "MOUNT",
        symbol: "mount",
        arity: 5,
        declaration:
            "long mount(long fd, long afd, const char *old, long flag, const char *aname);",
        note: "name space: mount a 9P conversation; afd is -1 when absent",
    },
    Stub {
        sys_name: "AWAIT",
        symbol: "await",
        arity: 2,
        declaration: "long await(char *buf, long nbuf);",
        note: "process: read a child's wait message",
    },
    Stub {
        sys_name: "PREAD",
        symbol: "pread",
        arity: 4,
        declaration: "long pread(long fd, void *buf, long nbuf, long off);",
        note: "descriptor: positioned read; off -1 streams",
    },
    Stub {
        sys_name: "PWRITE",
        symbol: "pwrite",
        arity: 4,
        declaration: "long pwrite(long fd, const void *buf, long nbuf, long off);",
        note: "descriptor: positioned write; off -1 streams",
    },
    Stub {
        sys_name: "NSEC",
        symbol: "nsec",
        arity: 0,
        declaration: "long nsec(void);",
        note: "clock: nanoseconds since the epoch; no argument slot",
    },
];

/// Parsed `#define NAME NUMBER` lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub number: u64,
    pub line: usize,
}

/// Parse a Harvey `sys.h` and return its numeric defines in file order.
pub fn parse_sys_h(text: &str) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("#define") else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        let Some(value) = fields.next() else {
            continue;
        };
        if value.contains('(') {
            continue;
        }
        let Ok(number) = value.parse::<u64>() else {
            continue;
        };
        entries.push(Entry { name: name.to_string(), number, line: line_no });
    }
    if entries.is_empty() {
        return Err("no numeric #define entries found (not a Harvey sys.h?)".into());
    }
    Ok(entries)
}

/// Validate that `entries` is exactly the frozen Harvey table.
pub fn validate_table(entries: &[Entry]) -> Result<(), String> {
    if entries.len() != HARVEY_SYS_H.len() {
        return Err(format!(
            "sys.h has {} numeric defines; the frozen table has {}",
            entries.len(),
            HARVEY_SYS_H.len()
        ));
    }
    for (entry, (name, number)) in entries.iter().zip(HARVEY_SYS_H.iter()) {
        if entry.name != *name || entry.number != *number {
            return Err(format!(
                "sys.h line {}: expected {} = {}, found {} = {}",
                entry.line, name, number, entry.name, entry.number
            ));
        }
    }
    Ok(())
}

/// Resolve an implemented syscall's number from the parsed table.
pub fn number_of(entries: &[Entry], sys_name: &str) -> Result<u64, String> {
    entries
        .iter()
        .find(|e| e.name == sys_name)
        .map(|e| e.number)
        .ok_or_else(|| format!("sys.h has no {sys_name}"))
}

/// The three generated files, keyed by their path below the APEX root.
#[derive(Clone, Debug)]
pub struct Outputs {
    pub header: String,
    pub x86_64: String,
    pub aarch64: String,
}

impl Outputs {
    pub fn files(&self) -> [(&'static str, &str); 3] {
        [
            ("sys/r9_sys.h", &self.header),
            ("arch/x86_64/syscall_stubs.S", &self.x86_64),
            ("arch/aarch64/syscall_stubs.S", &self.aarch64),
        ]
    }
}

const GENERATED_BY: &str =
    "Generated by vendor/apex/tools/gen_syscalls from Harvey's sys/src/libc/9syscall/sys.h. Do not edit.";

/// Generate the header and both stub files from a sys.h text.
pub fn generate(sys_h_text: &str) -> Result<Outputs, String> {
    let entries = parse_sys_h(sys_h_text)?;
    validate_table(&entries)?;
    Ok(Outputs {
        header: emit_header(&entries)?,
        x86_64: emit_x86_64(&entries)?,
        aarch64: emit_aarch64(&entries)?,
    })
}

fn emit_header(entries: &[Entry]) -> Result<String, String> {
    let mut out = String::new();
    writeln!(out, "/* {GENERATED_BY}").unwrap();
    writeln!(out, " *").unwrap();
    writeln!(out, " * Harvey's table is shared by r9's x86_64 and aarch64").unwrap();
    writeln!(out, " * dispatchers; this header is the same numbers for both.").unwrap();
    writeln!(out, " * The SEEK and SEGATTACH wrappers below are r9's:").unwrap();
    writeln!(out, " * SEEK writes its result through rv, and SEGATTACH takes five").unwrap();
    writeln!(out, " * arguments with a full 64-bit len and an fd (-1 for anonymous).").unwrap();
    writeln!(out, " */").unwrap();
    writeln!(out, "#ifndef R9_SYS_H").unwrap();
    writeln!(out, "#define R9_SYS_H").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "/* Harvey numbers 0..54. */").unwrap();
    for entry in entries {
        writeln!(out, "#define R9_SYS_{} {}", entry.name, entry.number).unwrap();
    }
    writeln!(out).unwrap();
    writeln!(
        out,
        "/* 1 when r9's DISPATCH table arms the slot, 0 when it is loud-unimplemented. */"
    )
    .unwrap();
    for entry in entries {
        let implemented = STUBS.iter().any(|s| s.sys_name == entry.name);
        writeln!(out, "#define R9_SYS_IS_IMPLEMENTED_{} {}", entry.name, u8::from(implemented))
            .unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "/* r9's rfork bits beyond Harvey's sys.h. */").unwrap();
    writeln!(out, "#define R9_RFNOLEGACY (1 << 18)").unwrap();
    writeln!(out, "#define R9_RFSTACK (1 << 19)").unwrap();
    writeln!(out, "/* RFSTACK rides with RFPROC | RFMEM: the second rfork argument is the")
        .unwrap();
    writeln!(out, " * child's stack pointer and the child starts there. */").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "/* The 5-argument SEGATTACH: attr, class, va, len, fd. */").unwrap();
    writeln!(out, "#define R9_SEGATTACH_NARGS 5").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "#define R9_SYS_STUB_COUNT {}", STUBS.len()).unwrap();
    writeln!(out).unwrap();
    writeln!(out, "#ifndef R9_SYS_NO_PROTOTYPES").unwrap();
    writeln!(out, "#ifdef __cplusplus").unwrap();
    writeln!(out, "extern \"C\" {{").unwrap();
    writeln!(out, "#endif").unwrap();
    writeln!(out, "#if defined(__GNUC__) || defined(__clang__)").unwrap();
    writeln!(out, "#define R9_NORETURN __attribute__((noreturn))").unwrap();
    writeln!(out, "#else").unwrap();
    writeln!(out, "#define R9_NORETURN").unwrap();
    writeln!(out, "#endif").unwrap();
    for stub in STUBS {
        let number = number_of(entries, stub.sys_name)?;
        writeln!(out, "/* {} ({}): {}. */", stub.sys_name, number, stub.note).unwrap();
        writeln!(out, "{}", stub.declaration).unwrap();
    }
    writeln!(out, "#undef R9_NORETURN").unwrap();
    writeln!(out, "#ifdef __cplusplus").unwrap();
    writeln!(out, "}}").unwrap();
    writeln!(out, "#endif").unwrap();
    writeln!(out, "#endif /* R9_SYS_NO_PROTOTYPES */").unwrap();
    writeln!(out).unwrap();
    writeln!(out, "#endif /* R9_SYS_H */").unwrap();
    Ok(out)
}

fn emit_x86_64(entries: &[Entry]) -> Result<String, String> {
    let mut out = String::new();
    writeln!(out, "/* {GENERATED_BY}").unwrap();
    writeln!(out, " *").unwrap();
    writeln!(out, " * r9 x86_64 wire ABI (x86_64/src/syscall.rs, raw.rs):").unwrap();
    writeln!(out, " * number in %rbp; return address at [rsp]; arguments at [rsp+8]").unwrap();
    writeln!(out, " * upward; trap `syscall`; result in %rax.  The argument pushes").unwrap();
    writeln!(out, " * reproduce raw.rs's sysN wrappers exactly, so a C call reaches").unwrap();
    writeln!(out, " * the kernel in the frame it expects.").unwrap();
    writeln!(out, " */").unwrap();
    writeln!(out, "    .text").unwrap();
    for stub in STUBS {
        let number = number_of(entries, stub.sys_name)?;
        writeln!(out).unwrap();
        writeln!(
            out,
            "/* {} ({}) -> {}; {} wire argument(s). */",
            stub.sys_name, number, stub.symbol, stub.arity
        )
        .unwrap();
        writeln!(out, "    .globl {}", stub.symbol).unwrap();
        writeln!(out, "    .type {}, @function", stub.symbol).unwrap();
        writeln!(out, "    .p2align 4").unwrap();
        writeln!(out, "{}:", stub.symbol).unwrap();
        writeln_x86_body(&mut out, stub.arity, number);
        writeln!(out, "    .size {}, .-{}", stub.symbol, stub.symbol).unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "    .section .note.GNU-stack,\"\",@progbits").unwrap();
    Ok(out)
}

fn writeln_x86_body(out: &mut String, arity: u8, number: u64) {
    writeln!(out, "    pushq %rbp").unwrap();
    // These stubs have no syscall-number parameter (unlike raw.rs's sysN),
    // so the C ABI's first argument register is %rdi.
    let arg_regs = ["%rdi", "%rsi", "%rdx", "%rcx", "%r8"];
    for reg in arg_regs[..arity as usize].iter().rev() {
        writeln!(out, "    pushq {reg}").unwrap();
    }
    let return_slot = 8 * (u64::from(arity) + 1);
    writeln!(out, "    pushq {return_slot}(%rsp)").unwrap();
    writeln!(out, "    movq ${number}, %rbp").unwrap();
    writeln!(out, "    syscall").unwrap();
    writeln!(out, "    addq ${}, %rsp", 8 * (u64::from(arity) + 1)).unwrap();
    writeln!(out, "    popq %rbp").unwrap();
    writeln!(out, "    ret").unwrap();
}

fn emit_aarch64(entries: &[Entry]) -> Result<String, String> {
    let mut out = String::new();
    writeln!(out, "/* {GENERATED_BY}").unwrap();
    writeln!(out, " *").unwrap();
    writeln!(out, " * r9 aarch64 wire ABI (aarch64/src/syscall.rs, raw.rs):").unwrap();
    writeln!(out, " * number in x0; the reserved LR slot at [sp]; arguments at [sp+8]").unwrap();
    writeln!(out, " * upward; trap `svc #0`; result in x0.  Each frame is 16-byte").unwrap();
    writeln!(out, " * aligned and mirrors raw.rs's sysN wrappers.").unwrap();
    writeln!(out, " */").unwrap();
    writeln!(out, "    .text").unwrap();
    for stub in STUBS {
        let number = number_of(entries, stub.sys_name)?;
        writeln!(out).unwrap();
        writeln!(
            out,
            "/* {} ({}) -> {}; {} wire argument(s). */",
            stub.sys_name, number, stub.symbol, stub.arity
        )
        .unwrap();
        writeln!(out, "    .globl {}", stub.symbol).unwrap();
        writeln!(out, "    .type {}, %function", stub.symbol).unwrap();
        writeln!(out, "    .p2align 4").unwrap();
        writeln!(out, "{}:", stub.symbol).unwrap();
        writeln_aarch64_body(&mut out, stub.arity, number);
        writeln!(out, "    .size {}, .-{}", stub.symbol, stub.symbol).unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "    .section .note.GNU-stack,\"\",%progbits").unwrap();
    Ok(out)
}

fn writeln_aarch64_body(out: &mut String, arity: u8, number: u64) {
    let frame = frame_size(arity);
    writeln!(out, "    sub sp, sp, #{frame}").unwrap();
    // The stub itself supplies the syscall number in x0, so the C ABI's
    // first argument (x0) is saved before x0 is overwritten.
    for index in 0..arity {
        writeln!(out, "    str x{index}, [sp, #{}]", 8 * (u64::from(index) + 1)).unwrap();
    }
    writeln!(out, "    mov x0, #{number}").unwrap();
    writeln!(out, "    svc #0").unwrap();
    writeln!(out, "    add sp, sp, #{frame}").unwrap();
    writeln!(out, "    ret").unwrap();
}

fn frame_size(arity: u8) -> u64 {
    let raw = 8 * (u64::from(arity) + 1);
    raw.div_ceil(16) * 16
}

/// Write all three generated files below `root`.
pub fn write_outputs(root: &Path, outputs: &Outputs) -> Result<(), String> {
    for (relative, contents) in outputs.files() {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, contents).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Compare the checked-in files with freshly generated output.
pub fn check_outputs(root: &Path, outputs: &Outputs) -> Result<(), Vec<String>> {
    let mut drift = Vec::new();
    for (relative, expected) in outputs.files() {
        let path = root.join(relative);
        match std::fs::read_to_string(&path) {
            Ok(actual) if actual == expected => {}
            Ok(_) => drift.push(format!("drift: {}", path.display())),
            Err(error) => {
                drift.push(format!("missing or unreadable: {} ({error})", path.display()))
            }
        }
    }
    if drift.is_empty() {
        Ok(())
    } else {
        Err(drift)
    }
}

/// The apex root recorded at compile time (the crate lives at
/// `<apex>/tools/gen_syscalls`).
pub fn default_root() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest.ancestors().nth(2).map(Path::to_path_buf)
}

/// Resolve sys.h: an explicit path wins, then the Harvey devshell exports,
/// then the provenance copy checked in beside this generator.
pub fn resolve_sys_h(explicit: Option<&Path>, root: &Path) -> Result<PathBuf, String> {
    let mut tried = Vec::new();
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        tried.push(path.display().to_string());
    }
    let suffix = Path::new("sys/src/libc/9syscall/sys.h");
    for variable in ["R9_HARVEY_DIR_AMD64", "R9_HARVEY_DIR_ARM64"] {
        if let Ok(dir) = std::env::var(variable) {
            let path = Path::new(&dir).join(suffix);
            if path.is_file() {
                return Ok(path);
            }
            tried.push(path.display().to_string());
        }
    }
    let vendored = root.join("sys/harvey_sys.h");
    if vendored.is_file() {
        return Ok(vendored);
    }
    tried.push(vendored.display().to_string());
    Err(format!("cannot find Harvey's sys.h; tried:\n  {}", tried.join("\n  ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VENDORED: &str = include_str!("../../../sys/harvey_sys.h");

    #[test]
    fn parses_the_frozen_table() {
        let entries = parse_sys_h(VENDORED).unwrap();
        validate_table(&entries).unwrap();
        assert_eq!(entries.len(), HARVEY_SYS_H.len());
        assert_eq!(number_of(&entries, "SEGATTACH").unwrap(), 30);
    }

    #[test]
    fn rejects_a_number_drift() {
        let text = VENDORED.replace("SEGATTACH\t30", "SEGATTACH\t33");
        let entries = parse_sys_h(&text).unwrap();
        assert!(validate_table(&entries).unwrap_err().contains("SEGATTACH"));
    }

    #[test]
    fn header_marks_the_r9_additions() {
        let outputs = generate(VENDORED).unwrap();
        assert!(outputs.header.contains("#define R9_SYS_SEGATTACH 30"));
        assert!(outputs.header.contains("#define R9_RFNOLEGACY (1 << 18)"));
        assert!(outputs.header.contains("#define R9_RFSTACK (1 << 19)"));
        assert!(outputs.header.contains("R9_SEGATTACH_NARGS 5"));
        assert!(outputs.header.contains("r9_segattach"));
    }

    #[test]
    fn stubs_use_the_r9_wire_form() {
        let outputs = generate(VENDORED).unwrap();
        assert!(outputs.x86_64.contains("movq $30, %rbp"));
        assert!(outputs.x86_64.contains("syscall"));
        assert!(outputs.x86_64.contains("addq $48, %rsp"));
        assert!(outputs.aarch64.contains("mov x0, #30"));
        assert!(outputs.aarch64.contains("svc #0"));
        assert!(outputs.aarch64.contains("str x4, [sp, #40]"));
    }

    #[test]
    fn segattach_is_five_argument_and_segfree_is_64_bit() {
        let segattach = STUBS.iter().find(|stub| stub.sys_name == "SEGATTACH").unwrap();
        assert_eq!(segattach.symbol, "r9_segattach");
        assert_eq!(segattach.arity, 5);
        assert!(segattach.declaration.contains("unsigned long len, long fd"));

        let segfree = STUBS.iter().find(|stub| stub.sys_name == "SEGFREE").unwrap();
        assert_eq!(segfree.symbol, "segfree");
        assert_eq!(segfree.arity, 2);
        assert!(segfree.declaration.contains("unsigned long len"));

        let outputs = generate(VENDORED).unwrap();
        let x86 = outputs
            .x86_64
            .split("r9_segattach:")
            .nth(1)
            .unwrap()
            .split(".size r9_segattach")
            .next()
            .unwrap();
        for line in [
            "pushq %r8",
            "pushq %rcx",
            "pushq %rdx",
            "pushq %rsi",
            "pushq %rdi",
            "pushq 48(%rsp)",
            "addq $48, %rsp",
        ] {
            assert!(x86.contains(line), "x86_64 segattach misses {line}");
        }
        let arm = outputs
            .aarch64
            .split("r9_segattach:")
            .nth(1)
            .unwrap()
            .split(".size r9_segattach")
            .next()
            .unwrap();
        for register in 0..5 {
            assert!(
                arm.contains(&format!("str x{register}, [sp, #{}]", 8 * (register + 1))),
                "aarch64 segattach misses x{register}"
            );
        }
    }

    #[test]
    fn stubs_save_the_c_abi_first_argument() {
        let outputs = generate(VENDORED).unwrap();
        let x86_close =
            outputs.x86_64.split("close:").nth(1).unwrap().split(".size close").next().unwrap();
        assert!(x86_close.contains("pushq %rdi"));
        assert!(!x86_close.contains("pushq %rsi"));
        let arm_close =
            outputs.aarch64.split("close:").nth(1).unwrap().split(".size close").next().unwrap();
        assert!(arm_close.contains("str x0, [sp, #8]"));
        assert!(!arm_close.contains("str x1, [sp, #8]"));
    }

    #[test]
    fn check_accepts_generated_files_and_rejects_drift() {
        let unique = format!(
            "r9-apex-gen-syscalls-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let outputs = generate(VENDORED).unwrap();
        write_outputs(&root, &outputs).unwrap();
        check_outputs(&root, &outputs).unwrap();

        let drifted = root.join("arch/aarch64/syscall_stubs.S");
        let mut text = std::fs::read_to_string(&drifted).unwrap();
        text.push_str("/* drift */\n");
        std::fs::write(&drifted, text).unwrap();
        let error = check_outputs(&root, &outputs).unwrap_err();
        assert_eq!(error.len(), 1);
        assert!(error[0].contains("syscall_stubs.S"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
