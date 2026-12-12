#![forbid(unsafe_code)]

use std::path::PathBuf;

use r9sl::cli::{Arch, ArchChoice, DEFAULT_CMDLINE, Options, dry_run, parse_args};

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
    image[0x238..0x23c].copy_from_slice(&4096u32.to_le_bytes());
    image
}

#[test]
fn the_command_line_parses_every_documented_flag() {
    let options = parse_args([
        "--kernel".to_string(),
        "/boot/bzImage".to_string(),
        "--initrd=/boot/initramfs".to_string(),
        "--cmdline".to_string(),
        "console=hvc0".to_string(),
        "--mem-mib".to_string(),
        "512".to_string(),
        "--disk".to_string(),
        "/dev/sd0".to_string(),
        "--share".to_string(),
        "r9host=/usr/glenda".to_string(),
        "--disk=/dev/sd1".to_string(),
        "--arch".to_string(),
        "aarch64".to_string(),
        "--dry-run".to_string(),
    ])
    .unwrap();
    assert_eq!(options.kernel, Some(PathBuf::from("/boot/bzImage")));
    assert_eq!(options.initrd, Some(PathBuf::from("/boot/initramfs")));
    assert_eq!(options.cmdline, "console=hvc0");
    assert_eq!(options.mem_mib, 512);
    assert_eq!(options.disks, vec![PathBuf::from("/dev/sd0"), PathBuf::from("/dev/sd1")]);
    assert_eq!(options.shares, vec![("r9host".to_string(), PathBuf::from("/usr/glenda"))]);
    assert_eq!(options.arch, ArchChoice::Arm64);
    assert!(options.dry_run);
    assert!(!options.help);
}

#[test]
fn defaults_and_refusals_are_explicit() {
    let defaults = Options::default();
    assert_eq!(defaults.cmdline, DEFAULT_CMDLINE);
    assert_eq!(defaults.mem_mib, 256);
    assert_eq!(defaults.arch, ArchChoice::Auto);

    assert!(parse_args(["r9sl".to_string()]).is_err(), "kernel is required");
    assert!(
        parse_args([
            "--kernel".to_string(),
            "x".to_string(),
            "--mem-mib".to_string(),
            "0".to_string()
        ])
        .is_err()
    );
    assert!(
        parse_args([
            "--kernel".to_string(),
            "x".to_string(),
            "--share".to_string(),
            "no-equals".to_string()
        ])
        .is_err()
    );
    assert!(
        parse_args([
            "--kernel".to_string(),
            "x".to_string(),
            "--arch".to_string(),
            "mips".to_string()
        ])
        .is_err()
    );
    assert!(parse_args(["--kernel".to_string(), "x".to_string(), "--bogus".to_string()]).is_err());
    assert!(parse_args(["--help".to_string()]).unwrap().help);
}

#[test]
fn dry_run_loads_an_x86_bzimage_and_builds_the_device_plan() {
    let path = std::env::temp_dir().join(format!("r9sl-cli-{}.img", std::process::id()));
    std::fs::write(&path, fake_bzimage(0x4000)).unwrap();
    let options =
        Options { kernel: Some(path.clone()), mem_mib: 32, dry_run: true, ..Options::default() };
    let plan = dry_run(&options).unwrap();
    assert_eq!(plan.arch, Arch::X86_64);
    assert_eq!(plan.entry, 0x0010_0200);
    assert_eq!(plan.mem_bytes, 32 * 1024 * 1024);
    assert_eq!(plan.boot_params, Some(0x0009_0000));
    assert!(plan.dtb.is_none());
    assert!(plan.cmdline.contains("console=hvc0"));
    assert!(plan.cmdline.contains("virtio_mmio.device=512@0xe0000000:1"));
    assert_eq!(plan.devices.len(), 3, "console, input and gpu");
    assert_eq!(plan.devices[0].name, "virtio-console");
    assert_eq!(plan.devices[1].name, "virtio-input");
    assert_eq!(plan.devices[2].name, "virtio-gpu");
    let _ = std::fs::remove_file(path);
}

#[test]
fn dry_run_refuses_an_unknown_kernel_format() {
    let path = std::env::temp_dir().join(format!("r9sl-cli-bad-{}.img", std::process::id()));
    std::fs::write(&path, vec![0u8; 1024]).unwrap();
    let options =
        Options { kernel: Some(path.clone()), mem_mib: 16, dry_run: true, ..Options::default() };
    let error = dry_run(&options).unwrap_err();
    assert!(error.contains("--arch"), "unknown format asks for --arch: {error}");
    let _ = std::fs::remove_file(path);
}
