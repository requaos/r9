#![forbid(unsafe_code)]

use r9sl::loader::x86::{
    BOOT_PARAMS_GPA, CMDLINE_GPA, E820_RAM, E820_RESERVED, X86BootConfig, load_bzimage,
};
use r9sl::mem::{GuestMemory, VecMemory};

const MEM_SIZE: u64 = 128 * 1024 * 1024;

/// A synthetic `bzImage`: a five-sector setup area and a protected-mode
/// payload with a valid setup header.
fn fake_bzimage(payload_len: usize) -> Vec<u8> {
    let setup_sects = 4usize;
    let mut image = vec![0u8; (setup_sects + 1) * 512 + payload_len];
    image[0x1f1] = setup_sects as u8;
    image[0x1fe..0x200].copy_from_slice(&0xaa55u16.to_le_bytes());
    image[0x202..0x206].copy_from_slice(&0x5372_6448u32.to_le_bytes());
    image[0x206..0x208].copy_from_slice(&0x020fu16.to_le_bytes());
    image[0x210] = 0xff;
    image[0x211] = 0x01;
    image[0x214..0x218].copy_from_slice(&0x0010_0000u32.to_le_bytes());
    image[0x22c..0x230].copy_from_slice(&0x37ff_ffffu32.to_le_bytes());
    image[0x230..0x234].copy_from_slice(&0x0020_0000u32.to_le_bytes());
    image[0x234] = 1;
    image[0x236..0x238].copy_from_slice(&1u16.to_le_bytes());
    image[0x238..0x23c].copy_from_slice(&2048u32.to_le_bytes());
    for (i, byte) in image[(setup_sects + 1) * 512..].iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }
    image
}

fn e820(mem: &VecMemory) -> Vec<(u64, u64, u32)> {
    let boot: &[u8] = &mem.as_slice()[BOOT_PARAMS_GPA as usize..][..4096];
    let count = boot[0x1e8] as usize;
    let mut out = Vec::new();
    for i in 0..count {
        let at = 0x2d0 + i * 20;
        let addr = u64::from_le_bytes(boot[at..at + 8].try_into().unwrap());
        let size = u64::from_le_bytes(boot[at + 8..at + 16].try_into().unwrap());
        let kind = u32::from_le_bytes(boot[at + 16..at + 20].try_into().unwrap());
        out.push((addr, size, kind));
    }
    out
}

#[test]
fn bzimage_loads_boot_params_cmdline_initrd_and_e820() {
    let image = fake_bzimage(0x6000);
    let initrd = b"r9 initramfs payload";
    let cmdline = "console=hvc0 root=/dev/ram0 rw init=/init";
    let mut mem = VecMemory::new(MEM_SIZE).unwrap();

    let info =
        load_bzimage(&mut mem, &image, Some(initrd), cmdline, &X86BootConfig::default()).unwrap();

    assert_eq!(info.entry, 0x0010_0200, "the 64-bit entry point is load + 0x200");
    assert_eq!(info.load_addr, 0x0010_0000);
    assert_eq!(info.kernel_end, 0x0010_0000 + 0x6000);
    assert_eq!(info.boot_params_gpa, BOOT_PARAMS_GPA);
    assert_eq!(info.cmdline_gpa, CMDLINE_GPA);

    let boot: &[u8] = &mem.as_slice()[BOOT_PARAMS_GPA as usize..][..4096];
    assert_eq!(&boot[0x202..0x206], b"HdrS");
    assert_eq!(u16::from_le_bytes(boot[0x1fe..0x200].try_into().unwrap()), 0xaa55);
    assert_eq!(boot[0x210], 0xff, "type_of_loader");
    assert_eq!(boot[0x211] & 1, 1, "LOADED_HIGH");
    assert_eq!(
        u32::from_le_bytes(boot[0x218..0x21c].try_into().unwrap()),
        info.initrd.unwrap().start as u32
    );
    assert_eq!(u32::from_le_bytes(boot[0x21c..0x220].try_into().unwrap()), initrd.len() as u32);
    assert_eq!(u32::from_le_bytes(boot[0x228..0x22c].try_into().unwrap()), CMDLINE_GPA as u32);
    assert_eq!(u32::from_le_bytes(boot[0x238..0x23c].try_into().unwrap()), 4096);

    let mut line = vec![0u8; cmdline.len() + 1];
    mem.read_bytes(CMDLINE_GPA, &mut line).unwrap();
    assert_eq!(line, format!("{cmdline}\0").into_bytes());

    let range = info.initrd.unwrap();
    let mut got = vec![0u8; initrd.len()];
    mem.read_bytes(range.start, &mut got).unwrap();
    assert_eq!(got, initrd);

    assert_eq!(
        mem.read_u32(0x0010_0000).unwrap(),
        u32::from_le_bytes(image[0xa00..0xa04].try_into().unwrap())
    );

    let table = e820(&mem);
    assert_eq!(
        table,
        vec![
            (0, 0x9fc00, E820_RAM),
            (0x9fc00, 0x400, E820_RESERVED),
            (0xf0000, 0x10000, E820_RESERVED),
            (0x0010_0000, MEM_SIZE - 0x0010_0000, E820_RAM),
        ]
    );
}

#[test]
fn corrupt_or_short_bzimages_are_refused() {
    let mut mem = VecMemory::new(MEM_SIZE).unwrap();
    let mut image = fake_bzimage(0x100);
    image[0x202..0x206].copy_from_slice(b"XXXX");
    assert!(load_bzimage(&mut mem, &image, None, "", &X86BootConfig::default()).is_err());
    assert!(load_bzimage(&mut mem, b"short", None, "", &X86BootConfig::default()).is_err());
    let image = fake_bzimage(0x100);
    let mut tiny = VecMemory::new(0x10_0000).unwrap();
    assert!(load_bzimage(&mut tiny, &image, None, "", &X86BootConfig::default()).is_err());
}

#[test]
fn an_explicit_initrd_address_is_honoured_and_overlap_is_refused() {
    let image = fake_bzimage(0x1000);
    let initrd = b"payload";
    let mut mem = VecMemory::new(MEM_SIZE).unwrap();
    let config = X86BootConfig { initrd_gpa: Some(0x0100_0000), ..X86BootConfig::default() };
    let info = load_bzimage(&mut mem, &image, Some(initrd), "x", &config).unwrap();
    assert_eq!(info.initrd.unwrap().start, 0x0100_0000);
    let mut got = vec![0u8; initrd.len()];
    mem.read_bytes(0x0100_0000, &mut got).unwrap();
    assert_eq!(got, initrd);

    let overlap = X86BootConfig { initrd_gpa: Some(0x0010_0400), ..X86BootConfig::default() };
    assert!(load_bzimage(&mut mem, &image, Some(initrd), "x", &overlap).is_err());
}
