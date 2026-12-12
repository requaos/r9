#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use r9sl::mem::GuestMemory;
use r9sl::vm_dev::{
    Arm64Regs, BackendMemory, CtlCommand, FsVmBackend, MockVmBackend, StdVmFsOps, VcpuRegs,
    VmBackend, VmExit, VmFsOps, X86Regs,
};

#[test]
fn ctl_commands_encode_and_parse() {
    let cases = [
        (CtlCommand::Run, "run"),
        (CtlCommand::Pause, "pause"),
        (CtlCommand::VcpuCreate { id: 0 }, "vcpu create 0"),
        (CtlCommand::VcpuRun { id: 3 }, "vcpu run 3"),
        (CtlCommand::VcpuPause { id: 3 }, "vcpu pause 3"),
        (CtlCommand::Memmap { slot: 0, gpa: 0x1_0000_0000, flags: 7 }, "memmap 0 0x100000000 7"),
        (CtlCommand::Irq { gsi: 32 }, "irq 32"),
        (CtlCommand::IrqLine { vector: 48, level: 1 }, "irqline 48 1"),
    ];
    for (command, line) in cases {
        assert_eq!(command.to_line(), line);
        assert_eq!(command.to_wire(), format!("{line}\n").into_bytes());
        assert_eq!(CtlCommand::parse(line), Ok(command));
    }
    assert_eq!(
        CtlCommand::parse("memmap 1 0xabc 3"),
        Ok(CtlCommand::Memmap { slot: 1, gpa: 0xabc, flags: 3 })
    );
    assert!(CtlCommand::parse("mmap 0 1 2").is_err());
    assert!(CtlCommand::parse("memmap x 1 2").is_err());
    assert!(CtlCommand::parse("vcpu run").is_err());
    assert!(CtlCommand::parse("").is_err());
}

#[test]
fn vm_exits_round_trip_in_64_byte_records() {
    let exits = [
        VmExit::MmioRead { gpa: 0x0a00_0000, size: 4 },
        VmExit::MmioWrite { gpa: 0x0a00_0004, size: 8, value: 0xdead_beef_cafe_f00d },
        VmExit::PioIn { port: 0x3f8, size: 1 },
        VmExit::PioOut { port: 0x3f8, size: 4, value: 0x41424344 },
        VmExit::Hlt,
        VmExit::Shutdown,
    ];
    for exit in exits {
        let bytes = exit.encode();
        assert_eq!(bytes.len(), 64);
        assert_eq!(VmExit::decode(&bytes), Ok(exit));
    }
    let mut unknown = VmExit::Hlt.encode();
    unknown[0..4].copy_from_slice(&99u32.to_le_bytes());
    assert!(VmExit::decode(&unknown).is_err());
    assert!(VmExit::decode(&VmExit::Hlt.encode()[..63]).is_err());
    let mut bad_size = VmExit::MmioRead { gpa: 0, size: 4 }.encode();
    bad_size[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert!(VmExit::decode(&bad_size).is_err());
}

#[test]
fn register_records_round_trip_for_both_architectures() {
    let x86 = X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000);
    let tagged = VcpuRegs::X86(x86);
    let bytes = tagged.encode();
    assert_eq!(bytes.len(), 196);
    assert_eq!(VcpuRegs::decode(&bytes), Ok(tagged));
    assert!(VcpuRegs::decode(&bytes[..8]).is_err());
    assert!(VcpuRegs::decode(&[9, 0, 0, 0]).is_err());

    let arm = Arm64Regs::boot(0x4008_0000, 0x47fe_0000, 0x4800_0000);
    let tagged = VcpuRegs::Arm64(arm);
    let bytes = tagged.encode();
    assert_eq!(bytes.len(), 4 + 34 * 8);
    assert_eq!(VcpuRegs::decode(&bytes), Ok(tagged));
}

#[test]
fn mock_backend_scripts_exits_memory_registers_and_irqs() {
    let mut vm = MockVmBackend::new(0x1000).unwrap();
    assert_eq!(vm.clone_vm(), Ok(0));
    assert_eq!(vm.clone_count(), 1);
    vm.run(0).unwrap();
    vm.ctl(0, &CtlCommand::Memmap { slot: 0, gpa: 0, flags: 7 }).unwrap();
    assert_eq!(vm.ctl_log(), &["run", "memmap 0 0x0 7"]);

    vm.mem_write(0, 0x100, b"guest").unwrap();
    let mut got = [0u8; 5];
    vm.mem_read(0, 0x100, &mut got).unwrap();
    assert_eq!(&got, b"guest");

    let regs = VcpuRegs::X86(X86Regs::long_mode(0x200, 0x100, 0x300));
    vm.set_regs(0, &regs).unwrap();
    assert_eq!(vm.get_regs(0), Ok(regs));

    vm.push_exit(VmExit::PioOut { port: 0x3f8, size: 1, value: 0x21 });
    assert_eq!(vm.wait_exit(0), Ok(VmExit::PioOut { port: 0x3f8, size: 1, value: 0x21 }));
    assert_eq!(vm.wait_exit(0), Err(r9sl::vm_dev::VmError::NoExit));
    vm.irq(0, 5).unwrap();
    assert_eq!(vm.irqs(), &[5]);
    assert_eq!(vm.take_irqs(), vec![5]);
    assert!(vm.irqs().is_empty());
    assert!(vm.mem_read(99, 0, &mut [0u8; 1]).is_err());
}

#[test]
fn backend_memory_exposes_the_vm_mem_node() {
    let mut vm = MockVmBackend::new(0x2000).unwrap();
    let id = vm.clone_vm().unwrap();
    {
        let mut guest = BackendMemory::new(&mut vm, id, 0x2000);
        guest.write_u32(0x40, 0x1234_5678).unwrap();
        assert_eq!(guest.read_u32(0x40).unwrap(), 0x1234_5678);
        assert!(guest.read_u32(0x1ffe).is_err());
    }
    assert_eq!(vm.memory().read_u32(0x40).unwrap(), 0x1234_5678);
}

#[test]
fn std_fs_ops_open_read_write_seek_and_close() {
    let path = std::env::temp_dir().join(format!("r9sl-fsops-{}", std::process::id()));
    std::fs::write(&path, b"hello").unwrap();
    let mut ops = StdVmFsOps::new();
    let mut name = path.to_string_lossy().as_bytes().to_vec();
    name.push(0);
    let fd = ops.open(&name, 2).unwrap();
    ops.seek(fd, 1).unwrap();
    let mut buf = [0u8; 3];
    assert_eq!(ops.read(fd, &mut buf), Ok(3));
    assert_eq!(&buf, b"ell");
    assert_eq!(ops.write(fd, b"!").unwrap(), 1);
    ops.close(fd);
    assert!(ops.read(fd, &mut buf).is_err());
    let _ = std::fs::remove_file(path);
}

#[derive(Clone)]
struct FakeFile {
    bytes: Vec<u8>,
    pos: usize,
}

struct FakeFs {
    files: BTreeMap<String, FakeFile>,
    fds: Vec<Option<String>>,
}

impl FakeFs {
    fn new() -> Self {
        Self { files: BTreeMap::new(), fds: Vec::new() }
    }

    fn add(&mut self, path: &str, bytes: Vec<u8>) {
        self.files.insert(path.to_string(), FakeFile { bytes, pos: 0 });
    }

    fn bytes(&self, path: &str) -> &[u8] {
        &self.files[path].bytes
    }
}

impl VmFsOps for FakeFs {
    fn open(&mut self, path: &[u8], _mode: u32) -> Result<i32, i32> {
        let path = String::from_utf8_lossy(path);
        let path = path.trim_end_matches('\0').to_string();
        if !self.files.contains_key(&path) {
            return Err(-1);
        }
        let fd = i32::try_from(self.fds.len()).map_err(|_| -1)?;
        self.fds.push(Some(path));
        Ok(fd)
    }

    fn read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
        let path = self.fds.get(fd as usize).and_then(Option::as_ref).ok_or(-1)?.clone();
        let file = self.files.get_mut(&path).ok_or(-1)?;
        let n = buf.len().min(file.bytes.len().saturating_sub(file.pos));
        if n > 0 {
            buf[..n].copy_from_slice(&file.bytes[file.pos..file.pos + n]);
            file.pos += n;
        }
        Ok(n)
    }

    fn write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, i32> {
        let path = self.fds.get(fd as usize).and_then(Option::as_ref).ok_or(-1)?.clone();
        let file = self.files.get_mut(&path).ok_or(-1)?;
        if file.pos + buf.len() > file.bytes.len() {
            file.bytes.resize(file.pos + buf.len(), 0);
        }
        file.bytes[file.pos..file.pos + buf.len()].copy_from_slice(buf);
        file.pos += buf.len();
        Ok(buf.len())
    }

    fn seek(&mut self, fd: i32, offset: u64) -> Result<(), i32> {
        let path = self.fds.get(fd as usize).and_then(Option::as_ref).ok_or(-1)?.clone();
        let file = self.files.get_mut(&path).ok_or(-1)?;
        file.pos = usize::try_from(offset).map_err(|_| -1)?;
        Ok(())
    }

    fn close(&mut self, fd: i32) {
        if let Some(slot) = self.fds.get_mut(fd as usize) {
            *slot = None;
        }
    }
}

#[test]
fn fs_backend_clones_and_uses_every_node() {
    let mut fs = FakeFs::new();
    fs.add("/dev/vm/clone", b"7\n".to_vec());
    fs.add("/dev/vm/7/ctl", Vec::new());
    fs.add("/dev/vm/7/mem", vec![0u8; 0x1000]);
    fs.add("/dev/vm/7/regs", Vec::new());
    let exit = VmExit::MmioWrite { gpa: 0x0a00_0000, size: 4, value: 9 };
    fs.add("/dev/vm/7/wait", exit.encode().to_vec());
    fs.add("/dev/vm/7/irq", Vec::new());

    let mut vm = FsVmBackend::new(fs);
    assert_eq!(vm.clone_vm(), Ok(7));
    assert_eq!(vm.id(), Some(7));
    assert_eq!(vm.clone_vm(), Err(r9sl::vm_dev::VmError::AlreadyCloned));

    vm.ctl(7, &CtlCommand::Memmap { slot: 0, gpa: 0x1_0000_0000, flags: 7 }).unwrap();
    vm.mem_write(7, 0x100, b"hello").unwrap();
    let mut got = [0u8; 5];
    vm.mem_read(7, 0x100, &mut got).unwrap();
    assert_eq!(&got, b"hello");
    assert_eq!(vm.wait_exit(7), Ok(exit));
    vm.irq(7, 32).unwrap();

    let regs = VcpuRegs::X86(X86Regs::long_mode(0x1000, 0x90000, 0x8f000));
    vm.set_regs(7, &regs).unwrap();
    assert_eq!(vm.get_regs(7), Ok(regs));

    assert_eq!(vm.ops().bytes("/dev/vm/7/ctl"), b"memmap 0 0x100000000 7\n");
    assert_eq!(vm.ops().bytes("/dev/vm/7/irq"), b"32\n");
    assert_eq!(&vm.ops().bytes("/dev/vm/7/mem")[0x100..0x105], b"hello");
    assert!(vm.mem_read(9, 0, &mut got).is_err());
}
