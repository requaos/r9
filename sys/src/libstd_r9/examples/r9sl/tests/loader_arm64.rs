#![forbid(unsafe_code)]

use r9sl::fdt::Fdt;
use r9sl::loader::arm64::{
    ARM64_IMAGE_MAGIC, Arm64BootConfig, MemoryRegion, VirtioMmioDevice, load_image,
};
use r9sl::mem::{GuestMemory, VecMemory};

const RAM_BASE: u64 = 0x4000_0000;
const RAM_SIZE: u64 = 128 * 1024 * 1024;
const VIRTIO_BASE: u64 = 0x0a00_0000;

fn fake_image(payload_len: usize) -> Vec<u8> {
    let mut image = vec![0u8; 64 + payload_len];
    image[0..4].copy_from_slice(&0x1400_001fu32.to_le_bytes());
    image[8..16].copy_from_slice(&0x0008_0000u64.to_le_bytes());
    image[16..24].copy_from_slice(&((64 + payload_len) as u64).to_le_bytes());
    image[24..32].copy_from_slice(&0u64.to_le_bytes());
    image[56..60].copy_from_slice(&ARM64_IMAGE_MAGIC.to_le_bytes());
    for (i, byte) in image[64..].iter_mut().enumerate() {
        *byte = (i % 253) as u8;
    }
    image
}

#[test]
fn arm64_image_and_fdt_describe_memory_chosen_and_virtio() {
    let image = fake_image(0x4000);
    let initrd = b"arm64 initramfs";
    let cmdline = "console=hvc0 root=/dev/ram0 rw init=/init";
    let mut mem = VecMemory::new(RAM_BASE + RAM_SIZE).unwrap();
    let devices = [
        VirtioMmioDevice { base: VIRTIO_BASE, size: 0x200, irq: Some(1) },
        VirtioMmioDevice { base: VIRTIO_BASE + 0x1000, size: 0x200, irq: Some(2) },
    ];
    let info = load_image(
        &mut mem,
        &image,
        Some(initrd),
        cmdline,
        MemoryRegion { base: RAM_BASE, size: RAM_SIZE },
        &devices,
        &Arm64BootConfig::default(),
    )
    .unwrap();

    assert_eq!(info.entry, RAM_BASE + 0x0008_0000);
    assert_eq!(info.image_end, info.entry + image.len() as u64);
    assert!(info.dtb_gpa >= RAM_BASE + RAM_SIZE - 0x10_0000);
    assert!(info.dtb_gpa + info.dtb_len as u64 <= RAM_BASE + RAM_SIZE);

    let mut entry = vec![0u8; 64];
    mem.read_bytes(info.entry, &mut entry).unwrap();
    assert_eq!(u32::from_le_bytes(entry[56..60].try_into().unwrap()), ARM64_IMAGE_MAGIC);
    assert_eq!(info.initrd.unwrap().start, align_up(info.image_end, 0x20_0000));
    let mut got = vec![0u8; initrd.len()];
    mem.read_bytes(info.initrd.unwrap().start, &mut got).unwrap();
    assert_eq!(got, initrd);

    let dtb = &mem.as_slice()[info.dtb_gpa as usize..][..info.dtb_len];
    assert_eq!(&dtb[0..4], &0xd00d_feedu32.to_be_bytes());
    assert_eq!(u32::from_be_bytes(dtb[20..24].try_into().unwrap()), 17);
    let fdt = Fdt::parse(dtb).unwrap();
    assert_eq!(fdt.total_size(), info.dtb_len);

    assert_eq!(fdt.property("/", "compatible").unwrap(), b"linux,dummy-virt\0");
    let memory_path = format!("/memory@{RAM_BASE:x}");
    let reg = fdt.property(&memory_path, "reg").unwrap();
    assert_eq!(decode_u64s(reg), vec![RAM_BASE, RAM_SIZE]);
    assert_eq!(fdt.property(&memory_path, "device_type").unwrap(), b"memory\0");

    let bootargs = fdt.property("/chosen", "bootargs").unwrap();
    assert_eq!(bootargs, format!("{cmdline}\0").as_bytes());
    assert_eq!(
        decode_u64s(fdt.property("/chosen", "linux,initrd-start").unwrap()),
        vec![info.initrd.unwrap().start]
    );
    assert_eq!(
        decode_u64s(fdt.property("/chosen", "linux,initrd-end").unwrap()),
        vec![info.initrd.unwrap().start + initrd.len() as u64]
    );

    let soc = fdt.property("/soc", "compatible").unwrap();
    assert_eq!(soc, b"simple-bus\0");
    let dev0 = format!("/soc/virtio_mmio@{VIRTIO_BASE:x}");
    assert_eq!(fdt.property(&dev0, "compatible").unwrap(), b"virtio,mmio\0");
    assert_eq!(decode_u64s(fdt.property(&dev0, "reg").unwrap()), vec![VIRTIO_BASE, 0x200]);
    assert_eq!(decode_u32s(fdt.property(&dev0, "interrupts").unwrap()), vec![1]);
    let dev1 = format!("/soc/virtio_mmio@{:x}", VIRTIO_BASE + 0x1000);
    assert!(fdt.property(&dev1, "compatible").is_some());
}

#[test]
fn fdt_rejects_a_corrupt_header() {
    let mut bytes = vec![0u8; 64];
    bytes[0..4].copy_from_slice(&0xd00d_feedu32.to_be_bytes());
    bytes[4..8].copy_from_slice(&64u32.to_be_bytes());
    bytes[20..24].copy_from_slice(&17u32.to_be_bytes());
    assert!(Fdt::parse(&bytes).is_err());
    assert!(Fdt::parse(b"not a dtb").is_err());
}

#[test]
fn bad_arm64_images_are_refused() {
    let mut mem = VecMemory::new(RAM_BASE + RAM_SIZE).unwrap();
    let mut image = fake_image(0x100);
    image[56..60].copy_from_slice(&0u32.to_le_bytes());
    assert!(
        load_image(
            &mut mem,
            &image,
            None,
            "",
            MemoryRegion { base: RAM_BASE, size: RAM_SIZE },
            &[],
            &Arm64BootConfig::default(),
        )
        .is_err()
    );
    assert!(
        load_image(
            &mut mem,
            b"short",
            None,
            "",
            MemoryRegion { base: RAM_BASE, size: RAM_SIZE },
            &[],
            &Arm64BootConfig::default(),
        )
        .is_err()
    );
}

fn decode_u64s(bytes: &[u8]) -> Vec<u64> {
    bytes.chunks_exact(8).map(|c| u64::from_be_bytes(c.try_into().unwrap())).collect()
}

fn decode_u32s(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_be_bytes(c.try_into().unwrap())).collect()
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}
