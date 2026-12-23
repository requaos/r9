use crate::driver_registry::{
    ACCELERATORS, AcceleratorCapabilities as Caps, AcceleratorKind, FdtDriver, PciDevice,
    PciDriver, PciId, PciMatch, ProbePriority, accelerator_available, accelerator_by_kind,
    accelerator_by_name, accelerator_feature_compiled, available_accelerators, capabilities_of,
    nodrv_excludes, probe_fdt_table, probe_fdt_table_cmdline, probe_pci_table,
    probe_pci_table_cmdline,
};
use port::fdt::{DeviceTree, Node};

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_cstr(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(value.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn build_dtb(nodes: &[(&str, &[&str])]) -> Vec<u8> {
    let mut structs = Vec::new();
    let mut strings = Vec::new();

    push_u32(&mut structs, 1);
    push_cstr(&mut structs, "");
    for (name, compatibles) in nodes {
        push_u32(&mut structs, 1);
        push_cstr(&mut structs, name);
        let name_off = strings.len() as u32;
        strings.extend_from_slice(b"compatible\0");
        let mut value = Vec::new();
        for compatible in *compatibles {
            value.extend_from_slice(compatible.as_bytes());
            value.push(0);
        }
        push_u32(&mut structs, 3);
        push_u32(&mut structs, value.len() as u32);
        push_u32(&mut structs, name_off);
        structs.extend_from_slice(&value);
        while structs.len() % 4 != 0 {
            structs.push(0);
        }
        push_u32(&mut structs, 2);
    }
    push_u32(&mut structs, 2);
    push_u32(&mut structs, 9);

    let rsv_off = 40usize;
    let struct_off = rsv_off + 16;
    let strings_off = struct_off + structs.len();
    let total = strings_off + strings.len();

    let mut blob = Vec::with_capacity(total);
    push_u32(&mut blob, 0xd00dfeed);
    push_u32(&mut blob, total as u32);
    push_u32(&mut blob, struct_off as u32);
    push_u32(&mut blob, strings_off as u32);
    push_u32(&mut blob, rsv_off as u32);
    push_u32(&mut blob, 17);
    push_u32(&mut blob, 16);
    push_u32(&mut blob, 0);
    push_u32(&mut blob, strings.len() as u32);
    push_u32(&mut blob, structs.len() as u32);
    blob.extend_from_slice(&[0u8; 16]);
    blob.extend_from_slice(&structs);
    blob.extend_from_slice(&strings);
    assert_eq!(blob.len(), total);
    blob
}

fn node_at(dt: &DeviceTree, index: usize) -> Node {
    dt.nodes().nth(index).expect("node index in range")
}

fn log_node(ctx: &mut Vec<String>, dt: &DeviceTree, index: usize) -> port::Result<()> {
    let node = node_at(dt, index);
    ctx.push(format!("{}@{index}", dt.node_name(&node).unwrap()));
    Ok(())
}

fn log_node_no_index(ctx: &mut Vec<String>, dt: &DeviceTree, index: usize) -> port::Result<()> {
    let node = node_at(dt, index);
    ctx.push(dt.node_name(&node).unwrap().to_string());
    Ok(())
}

fn probe_fail_on_bad(ctx: &mut Vec<String>, dt: &DeviceTree, index: usize) -> port::Result<()> {
    let node = node_at(dt, index);
    let name = dt.node_name(&node).unwrap().to_string();
    ctx.push(name.clone());
    if name == "bad" { Err("boom") } else { Ok(()) }
}

fn probe_always_fail_later(
    ctx: &mut Vec<String>,
    dt: &DeviceTree,
    index: usize,
) -> port::Result<()> {
    let node = node_at(dt, index);
    ctx.push(dt.node_name(&node).unwrap().to_string());
    Err("later boom")
}

#[test]
fn fdt_priority_order_overrides_table_order() {
    let blob = build_dtb(&[
        ("irq-node", &["irq,compat"]),
        ("clk-node", &["clk,compat"]),
        ("bus-node", &["bus,compat"]),
        ("dev-a-node", &["dev-a,compat"]),
        ("dev-b-node", &["dev-b,compat"]),
    ]);
    let dt = DeviceTree::new(&blob).unwrap();
    let drivers = [
        FdtDriver {
            name: "dev-a",
            compatibles: &["dev-a,compat"],
            priority: ProbePriority::Device,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "bus",
            compatibles: &["bus,compat"],
            priority: ProbePriority::BusController,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "dev-b",
            compatibles: &["dev-b,compat"],
            priority: ProbePriority::Device,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "clk",
            compatibles: &["clk,compat"],
            priority: ProbePriority::ClockReset,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "irq",
            compatibles: &["irq,compat"],
            priority: ProbePriority::IrqController,
            probe: log_node_no_index,
        },
    ];
    let mut calls = Vec::new();
    let summary = probe_fdt_table(&dt, &drivers, &mut calls);
    assert_eq!(calls, ["irq-node", "clk-node", "bus-node", "dev-a-node", "dev-b-node"]);
    assert_eq!(summary.matched, 5);
    assert_eq!(summary.probed, 5);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.excluded, 0);
    assert_eq!(summary.last_error, None);
    assert_eq!(summary.last_failed_driver, None);
}

#[test]
fn fdt_compatible_matching_probes_every_matching_node_once() {
    let blob = build_dtb(&[
        ("old-node", &["vendor,old", "vendor,generic"]),
        ("other-node", &["other,thing"]),
        ("new-node", &["vendor,new"]),
        ("both-node", &["vendor,new", "vendor,old"]),
    ]);
    let dt = DeviceTree::new(&blob).unwrap();
    let drivers = [
        FdtDriver {
            name: "match-driver",
            compatibles: &["vendor,new", "vendor,old"],
            priority: ProbePriority::Device,
            probe: log_node,
        },
        FdtDriver {
            name: "absent-driver",
            compatibles: &["not,present"],
            priority: ProbePriority::Device,
            probe: log_node,
        },
    ];
    let mut calls = Vec::new();
    let summary = probe_fdt_table(&dt, &drivers, &mut calls);
    assert_eq!(calls, ["old-node@1", "new-node@3", "both-node@4"]);
    assert_eq!(summary.matched, 3);
    assert_eq!(summary.probed, 3);
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.failed, 0);
}

#[test]
fn fdt_compatible_matching_is_exact_not_substring() {
    let blob = build_dtb(&[("new-node", &["vendor,new"])]);
    let dt = DeviceTree::new(&blob).unwrap();
    let drivers = [FdtDriver {
        name: "substring-driver",
        compatibles: &["vendor"],
        priority: ProbePriority::Device,
        probe: log_node,
    }];
    let mut calls = Vec::new();
    let summary = probe_fdt_table(&dt, &drivers, &mut calls);
    assert!(calls.is_empty());
    assert_eq!(summary.matched, 0);
    assert_eq!(summary.skipped, 1);
}

#[test]
fn fdt_probe_failure_is_tolerated_and_later_drivers_run() {
    let blob = build_dtb(&[
        ("bad", &["fail,compat"]),
        ("good", &["fail,compat"]),
        ("later", &["later,compat"]),
        ("also", &["also,compat"]),
        ("tail", &["tail,compat"]),
    ]);
    let dt = DeviceTree::new(&blob).unwrap();
    let drivers = [
        FdtDriver {
            name: "fail-driver",
            compatibles: &["fail,compat"],
            priority: ProbePriority::Device,
            probe: probe_fail_on_bad,
        },
        FdtDriver {
            name: "later-driver",
            compatibles: &["later,compat"],
            priority: ProbePriority::Device,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "also-fails",
            compatibles: &["also,compat"],
            priority: ProbePriority::Device,
            probe: probe_always_fail_later,
        },
        FdtDriver {
            name: "tail-driver",
            compatibles: &["tail,compat"],
            priority: ProbePriority::Device,
            probe: log_node_no_index,
        },
    ];
    let mut calls = Vec::new();
    let summary = probe_fdt_table(&dt, &drivers, &mut calls);
    assert_eq!(calls, ["bad", "good", "later", "also", "tail"]);
    assert_eq!(summary.matched, 5);
    assert_eq!(summary.probed, 3);
    assert_eq!(summary.failed, 2);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.last_error, Some("later boom"));
    assert_eq!(summary.last_failed_driver, Some("also-fails"));
}

#[test]
fn pci_match_filters_all_fields_and_wildcards() {
    let dev0 =
        PciDevice { vendor: 0x1af4, device: 0x1000, class: 0x02, subclass: 0x00, prog_if: 0x00 };
    let dev1 =
        PciDevice { vendor: 0x1af4, device: 0x1001, class: 0x01, subclass: 0x06, prog_if: 0x01 };
    let dev2 =
        PciDevice { vendor: 0x8086, device: 0x1234, class: 0x02, subclass: 0x80, prog_if: 0x10 };
    let devices = [dev0, dev1, dev2];

    let exact = PciMatch {
        vendor: Some(0x1af4),
        device: Some(0x1000),
        class: Some(0x02),
        subclass: Some(0x00),
        prog_if: Some(0x00),
    };
    assert!(exact.matches(&dev0));
    assert!(!exact.matches(&dev1));
    assert!(!exact.matches(&dev2));

    let vendor_only = PciMatch { vendor: Some(0x1af4), ..PciMatch::default() };
    assert_eq!(
        devices.iter().filter(|dev| vendor_only.matches(*dev)).collect::<Vec<_>>(),
        [&dev0, &dev1]
    );

    let class_subclass =
        PciMatch { class: Some(0x02), subclass: Some(0x00), ..PciMatch::default() };
    assert!(class_subclass.matches(&dev0));
    assert!(!class_subclass.matches(&dev2));

    let class_only = PciMatch { class: Some(0x02), ..PciMatch::default() };
    assert!(class_only.matches(&dev0));
    assert!(class_only.matches(&dev2));
    assert!(!class_only.matches(&dev1));

    let device_only = PciMatch { device: Some(0x1001), ..PciMatch::default() };
    assert!(!device_only.matches(&dev0));
    assert!(device_only.matches(&dev1));
    assert!(!device_only.matches(&dev2));

    let prog_if = PciMatch { prog_if: Some(0x10), ..PciMatch::default() };
    assert!(!prog_if.matches(&dev0));
    assert!(!prog_if.matches(&dev1));
    assert!(prog_if.matches(&dev2));

    let mismatch = PciMatch { vendor: Some(0x10de), ..PciMatch::default() };
    assert!(devices.iter().all(|dev| !mismatch.matches(dev)));

    let wildcard = PciMatch::default();
    assert!(devices.iter().all(|dev| wildcard.matches(dev)));
}

fn pci_probe_exact_dev0(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("exact-dev0:{:04x}", dev.device));
    Ok(())
}

fn pci_probe_vendor(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("vendor:{:04x}", dev.device));
    Ok(())
}

fn pci_probe_class(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("class:{:04x}", dev.device));
    Ok(())
}

fn pci_probe_prog_if(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("prog-if:{:04x}", dev.device));
    Ok(())
}

fn pci_probe_wildcard(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("wildcard:{:04x}", dev.device));
    Ok(())
}

#[test]
fn pci_probe_walks_devices_then_drivers_and_probes_every_match() {
    let devices = [
        PciDevice { vendor: 0x1af4, device: 0x1000, class: 0x02, subclass: 0x00, prog_if: 0x00 },
        PciDevice { vendor: 0x1af4, device: 0x1001, class: 0x01, subclass: 0x06, prog_if: 0x01 },
        PciDevice { vendor: 0x8086, device: 0x1234, class: 0x02, subclass: 0x80, prog_if: 0x10 },
    ];
    let drivers = [
        PciDriver {
            name: "exact-dev0",
            matcher: PciMatch { vendor: Some(0x1af4), device: Some(0x1000), ..PciMatch::default() },
            probe: pci_probe_exact_dev0,
        },
        PciDriver {
            name: "vendor-1af4",
            matcher: PciMatch { vendor: Some(0x1af4), ..PciMatch::default() },
            probe: pci_probe_vendor,
        },
        PciDriver {
            name: "class-02-00",
            matcher: PciMatch { class: Some(0x02), subclass: Some(0x00), ..PciMatch::default() },
            probe: pci_probe_class,
        },
        PciDriver {
            name: "mismatch",
            matcher: PciMatch { vendor: Some(0x10de), ..PciMatch::default() },
            probe: pci_probe_wildcard,
        },
        PciDriver {
            name: "prog-if-10",
            matcher: PciMatch { prog_if: Some(0x10), ..PciMatch::default() },
            probe: pci_probe_prog_if,
        },
        PciDriver { name: "wildcard", matcher: PciMatch::default(), probe: pci_probe_wildcard },
    ];
    let mut calls = Vec::new();
    let summary = probe_pci_table(&devices, &drivers, &mut calls);
    assert_eq!(
        calls,
        [
            "exact-dev0:1000",
            "vendor:1000",
            "class:1000",
            "wildcard:1000",
            "vendor:1001",
            "wildcard:1001",
            "prog-if:1234",
            "wildcard:1234",
        ]
    );
    assert_eq!(summary.matched, 8);
    assert_eq!(summary.probed, 8);
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.excluded, 0);
}

#[test]
fn pci_probe_failure_is_tolerated_across_devices_and_drivers() {
    fn probe_fail(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
        ctx.push(format!("fail:{:04x}", dev.device));
        Err("pci boom")
    }

    fn probe_after(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
        ctx.push(format!("after:{:04x}", dev.device));
        Ok(())
    }

    fn probe_tail(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
        ctx.push(format!("tail:{:04x}", dev.device));
        Ok(())
    }

    let devices = [
        PciDevice { vendor: 0x1af4, device: 0x1000, class: 0x02, subclass: 0x00, prog_if: 0x00 },
        PciDevice { vendor: 0x1af4, device: 0x1001, class: 0x01, subclass: 0x06, prog_if: 0x01 },
    ];
    let drivers = [
        PciDriver {
            name: "fail-driver",
            matcher: PciMatch { vendor: Some(0x1af4), ..PciMatch::default() },
            probe: probe_fail,
        },
        PciDriver {
            name: "after-driver",
            matcher: PciMatch { device: Some(0x1000), ..PciMatch::default() },
            probe: probe_after,
        },
        PciDriver { name: "tail-driver", matcher: PciMatch::default(), probe: probe_tail },
    ];
    let mut calls = Vec::new();
    let summary = probe_pci_table(&devices, &drivers, &mut calls);
    assert_eq!(calls, ["fail:1000", "after:1000", "tail:1000", "fail:1001", "tail:1001"]);
    assert_eq!(summary.matched, 5);
    assert_eq!(summary.probed, 3);
    assert_eq!(summary.failed, 2);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.last_error, Some("pci boom"));
    assert_eq!(summary.last_failed_driver, Some("fail-driver"));
}

#[test]
fn pci_probe_accepts_custom_pci_id_impls() {
    struct Custom {
        id: PciDevice,
    }

    impl PciId for Custom {
        fn vendor(&self) -> u16 {
            self.id.vendor
        }

        fn device(&self) -> u16 {
            self.id.device
        }

        fn class(&self) -> u8 {
            self.id.class
        }

        fn subclass(&self) -> u8 {
            self.id.subclass
        }

        fn prog_if(&self) -> u8 {
            self.id.prog_if
        }
    }

    fn probe_custom(count: &mut usize, _dev: &Custom) -> port::Result<()> {
        *count += 1;
        Ok(())
    }

    let devices = [Custom {
        id: PciDevice {
            vendor: 0x1af4,
            device: 0x1000,
            class: 0x02,
            subclass: 0x00,
            prog_if: 0x00,
        },
    }];
    let drivers = [PciDriver {
        name: "custom-driver",
        matcher: PciMatch { vendor: Some(0x1af4), ..PciMatch::default() },
        probe: probe_custom,
    }];
    let mut count = 0;
    let summary = probe_pci_table(&devices, &drivers, &mut count);
    assert_eq!(count, 1);
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.probed, 1);
}

#[test]
fn nodrv_excludes_parses_csv_exactly_with_whitespace() {
    assert!(!nodrv_excludes("", "uart"));
    assert!(!nodrv_excludes("console=ttyS0", "uart"));
    assert!(nodrv_excludes("nodrv=uart", "uart"));
    assert!(nodrv_excludes("console=ttyS0 nodrv=uart", "uart"));
    assert!(!nodrv_excludes("nodrv=uart16550", "uart"));
    assert!(!nodrv_excludes("nodrv=uart", "uart16550"));
    assert!(!nodrv_excludes("nodrv=UART", "uart"));
    assert!(!nodrv_excludes("xnodrv=uart", "uart"));
    assert!(!nodrv_excludes("nodrv=", "uart"));
    assert!(!nodrv_excludes("nodrv=uart", ""));

    assert!(nodrv_excludes("nodrv=plic,uart,gic", "plic"));
    assert!(nodrv_excludes("nodrv=plic,uart,gic", "uart"));
    assert!(nodrv_excludes("nodrv=plic,uart,gic", "gic"));
    assert!(!nodrv_excludes("nodrv=plic,uart,gic", "gicv3"));

    assert!(nodrv_excludes("nodrv=plic, uart , gic", "uart"));
    assert!(nodrv_excludes("nodrv= plic , uart ", "plic"));
    assert!(nodrv_excludes("nodrv=foo,,bar", "bar"));

    assert!(nodrv_excludes("nodrv=uart nodrv=plic", "plic"));
    assert!(nodrv_excludes("root=/dev/ram nodrv=uart init=/bin/sh", "uart"));
    assert!(!nodrv_excludes("nodrv=foo,bar", "foo bar"));
}

#[test]
fn fdt_nodrv_excludes_drivers_even_when_compatible_exists() {
    let blob = build_dtb(&[
        ("plic-node", &["riscv,plic"]),
        ("uart-node", &["ns16550a"]),
        ("clk-node", &["fixed-clk"]),
    ]);
    let dt = DeviceTree::new(&blob).unwrap();
    let drivers = [
        FdtDriver {
            name: "uart",
            compatibles: &["ns16550a"],
            priority: ProbePriority::Device,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "plic",
            compatibles: &["riscv,plic"],
            priority: ProbePriority::IrqController,
            probe: log_node_no_index,
        },
        FdtDriver {
            name: "clk",
            compatibles: &["fixed-clk"],
            priority: ProbePriority::ClockReset,
            probe: log_node_no_index,
        },
    ];

    let mut calls = Vec::new();
    let summary = probe_fdt_table(&dt, &drivers, &mut calls);
    assert_eq!(calls, ["plic-node", "clk-node", "uart-node"]);
    assert_eq!(summary.matched, 3);
    assert_eq!(summary.probed, 3);
    assert_eq!(summary.excluded, 0);

    let mut calls = Vec::new();
    let summary =
        probe_fdt_table_cmdline(&dt, &drivers, &mut calls, "console=ttyS0 nodrv=uart, plic");
    assert_eq!(calls, ["clk-node"]);
    assert_eq!(summary.matched, 1);
    assert_eq!(summary.probed, 1);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.excluded, 2);

    let mut calls = Vec::new();
    let summary = probe_fdt_table_cmdline(&dt, &drivers, &mut calls, "console=ttyS0 nodrv=other");
    assert_eq!(calls, ["plic-node", "clk-node", "uart-node"]);
    assert_eq!(summary.matched, 3);
    assert_eq!(summary.excluded, 0);
}

fn pci_probe_a(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("a:{:04x}", dev.device));
    Ok(())
}

fn pci_probe_b(ctx: &mut Vec<String>, dev: &PciDevice) -> port::Result<()> {
    ctx.push(format!("b:{:04x}", dev.device));
    Ok(())
}

#[test]
fn pci_nodrv_excludes_drivers_once_and_leaves_others_enabled() {
    let devices = [
        PciDevice { vendor: 0x1af4, device: 0x1000, class: 0x02, subclass: 0x00, prog_if: 0x00 },
        PciDevice { vendor: 0x1af4, device: 0x1001, class: 0x01, subclass: 0x06, prog_if: 0x01 },
    ];
    let drivers = [
        PciDriver { name: "pci-a", matcher: PciMatch::default(), probe: pci_probe_a },
        PciDriver { name: "pci-b", matcher: PciMatch::default(), probe: pci_probe_b },
    ];

    let mut calls = Vec::new();
    let summary = probe_pci_table(&devices, &drivers, &mut calls);
    assert_eq!(calls, ["a:1000", "b:1000", "a:1001", "b:1001"]);
    assert_eq!(summary.matched, 4);
    assert_eq!(summary.probed, 4);
    assert_eq!(summary.excluded, 0);

    let mut calls = Vec::new();
    let summary = probe_pci_table_cmdline(&devices, &drivers, &mut calls, "nodrv=pci-a");
    assert_eq!(calls, ["b:1000", "b:1001"]);
    assert_eq!(summary.matched, 2);
    assert_eq!(summary.probed, 2);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.excluded, 1);

    let mut calls = Vec::new();
    let summary = probe_pci_table_cmdline(&devices, &drivers, &mut calls, "nodrv= pci-a , pci-b ");
    assert!(calls.is_empty());
    assert_eq!(summary.matched, 0);
    assert_eq!(summary.probed, 0);
    assert_eq!(summary.skipped, 0);
    assert_eq!(summary.excluded, 2);

    let mut calls = Vec::new();
    let summary = probe_pci_table_cmdline(&devices, &drivers, &mut calls, "console=ttyS0");
    assert_eq!(calls, ["a:1000", "b:1000", "a:1001", "b:1001"]);
    assert_eq!(summary.matched, 4);
    assert_eq!(summary.excluded, 0);
}

#[test]
fn accelerator_registry_lists_all_kinds_with_expected_capabilities() {
    let display_output = Caps::DISPLAY | Caps::PRESENT;
    let display_controller = display_output | Caps::DMA | Caps::FENCE;
    let expected = [
        (AcceleratorKind::Mali, "mali", "drv-mali", Caps::MALI),
        (AcceleratorKind::Vop2, "vop2", "drv-vop2", display_controller),
        (AcceleratorKind::NativeHdmi, "rockchip-hdmi", "drv-rockchip-hdmi", display_output),
        (AcceleratorKind::SecondaryDp, "rockchip-dp", "drv-rockchip-dp", display_output),
        (AcceleratorKind::Lt8711uxd, "lt8711uxd", "drv-lt8711uxd", display_output),
        (AcceleratorKind::Rknn, "rknn", "drv-rknn", Caps::NPU),
    ];
    assert_eq!(ACCELERATORS.len(), expected.len());
    assert_eq!(ACCELERATORS.len(), AcceleratorKind::ALL.len());
    for (kind, name, feature, capabilities) in expected {
        let descriptor = accelerator_by_kind(kind).expect("kind lookup");
        assert_eq!(descriptor.kind, kind);
        assert_eq!(descriptor.name, name);
        assert_eq!(descriptor.feature, feature);
        assert_eq!(descriptor.capabilities, capabilities);
        assert_eq!(capabilities_of(kind), capabilities);
        assert_eq!(accelerator_by_name(name).map(|found| found.kind), Some(kind));
    }
    let kinds: Vec<_> = ACCELERATORS.iter().map(|descriptor| descriptor.kind).collect();
    assert_eq!(kinds, AcceleratorKind::ALL.to_vec());
    assert!(accelerator_by_name("").is_none());
    assert!(accelerator_by_name("v3d").is_none());
}

#[test]
fn accelerator_capability_bitset_has_distinct_const_bits() {
    let all_bits = [
        Caps::RENDER,
        Caps::COMPUTE,
        Caps::DMA,
        Caps::FENCE,
        Caps::TEXTURE,
        Caps::DISPLAY,
        Caps::PRESENT,
        Caps::MODEL,
        Caps::TENSOR,
    ];
    for (index, bit) in all_bits.iter().enumerate() {
        assert!(bit.bits().is_power_of_two(), "bit {index} is not a single bit");
        for other in &all_bits[index + 1..] {
            assert_eq!(bit.intersection(*other), Caps::NONE);
            assert!(!bit.intersects(*other));
        }
    }
    let expected_mali = Caps::RENDER
        | Caps::COMPUTE
        | Caps::DMA
        | Caps::FENCE
        | Caps::TEXTURE
        | Caps::DISPLAY
        | Caps::PRESENT;
    assert_eq!(Caps::MALI, expected_mali);
    assert_eq!(Caps::MALI.bits().count_ones(), 7);
    let expected_npu =
        Caps::COMPUTE | Caps::DMA | Caps::MODEL | Caps::TENSOR | Caps::FENCE;
    assert_eq!(Caps::NPU, expected_npu);
    assert_eq!(Caps::NPU.bits().count_ones(), 5);
    assert_eq!(Caps::MALI.intersection(Caps::NPU), Caps::COMPUTE | Caps::DMA | Caps::FENCE);
    assert!(Caps::NONE.is_empty());
    assert!(Caps::MALI.contains(Caps::RENDER | Caps::DISPLAY));
    assert!(!Caps::NPU.contains(Caps::DISPLAY));
    assert_eq!(Caps::MALI.union(Caps::NONE), Caps::MALI);
}

#[test]
fn rknn_and_npu_capabilities_exclude_graphics_and_display() {
    let forbidden = Caps::RENDER | Caps::DISPLAY | Caps::PRESENT | Caps::TEXTURE;
    let expected_npu =
        Caps::COMPUTE | Caps::DMA | Caps::MODEL | Caps::TENSOR | Caps::FENCE;
    assert_eq!(Caps::NPU, expected_npu);
    assert_eq!(Caps::NPU.intersection(forbidden), Caps::NONE);

    let rknn = accelerator_by_kind(AcceleratorKind::Rknn).expect("rknn descriptor");
    assert_eq!(rknn.name, "rknn");
    assert_eq!(rknn.feature, "drv-rknn");
    assert_eq!(rknn.capabilities, expected_npu);
    assert_eq!(rknn.capabilities.intersection(forbidden), Caps::NONE);
    assert!(!rknn.capabilities.intersects(forbidden));
    for capability in [Caps::RENDER, Caps::DISPLAY, Caps::PRESENT, Caps::TEXTURE] {
        assert!(!rknn.capabilities.contains(capability));
    }
    assert!(rknn.capabilities.contains(Caps::COMPUTE | Caps::MODEL | Caps::TENSOR));

    for descriptor in ACCELERATORS {
        let is_npu = descriptor.kind == AcceleratorKind::Rknn
            || !descriptor.capabilities.intersection(Caps::MODEL | Caps::TENSOR).is_empty();
        if is_npu {
            assert!(
                !descriptor.capabilities.intersects(forbidden),
                "{} exposes graphics or display capability",
                descriptor.name
            );
        }
    }
}

#[test]
fn all_accelerators_are_disabled_by_default() {
    assert!(ACCELERATORS.iter().all(|descriptor| !descriptor.enabled_by_default));
    assert!(!accelerator_feature_compiled("drv-unknown"));
    assert!(!accelerator_feature_compiled("drv-mali "));
}

#[test]
fn accelerator_availability_matches_each_locked_cargo_feature() {
    let expected = [
        (AcceleratorKind::Mali, "drv-mali", cfg!(feature = "drv-mali")),
        (AcceleratorKind::Vop2, "drv-vop2", cfg!(feature = "drv-vop2")),
        (
            AcceleratorKind::NativeHdmi,
            "drv-rockchip-hdmi",
            cfg!(feature = "drv-rockchip-hdmi"),
        ),
        (
            AcceleratorKind::SecondaryDp,
            "drv-rockchip-dp",
            cfg!(feature = "drv-rockchip-dp"),
        ),
        (
            AcceleratorKind::Lt8711uxd,
            "drv-lt8711uxd",
            cfg!(feature = "drv-lt8711uxd"),
        ),
        (AcceleratorKind::Rknn, "drv-rknn", cfg!(feature = "drv-rknn")),
    ];
    let mut enabled_kinds = Vec::new();
    for (kind, feature, enabled) in expected {
        let descriptor = accelerator_by_kind(kind).expect("descriptor");
        assert_eq!(descriptor.feature, feature);
        assert_eq!(accelerator_feature_compiled(feature), enabled, "{feature}");
        assert_eq!(descriptor.available(), enabled, "{feature}");
        assert_eq!(accelerator_available(kind), enabled, "{feature}");
        if enabled {
            enabled_kinds.push(kind);
        }
    }
    let listed: Vec<_> = available_accelerators().map(|descriptor| descriptor.kind).collect();
    assert_eq!(listed, enabled_kinds);
    for descriptor in ACCELERATORS {
        assert!(
            expected.iter().any(|(_, feature, _)| descriptor.feature == *feature),
            "unexpected feature {}",
            descriptor.feature
        );
    }
    for (_, feature, _) in expected {
        assert_eq!(
            ACCELERATORS.iter().filter(|descriptor| descriptor.feature == feature).count(),
            1,
            "{feature}"
        );
    }
}

#[cfg(not(any(
    feature = "drv-mali",
    feature = "drv-vop2",
    feature = "drv-rockchip-hdmi",
    feature = "drv-rockchip-dp",
    feature = "drv-lt8711uxd",
    feature = "drv-rknn"
)))]
#[test]
fn accelerators_report_unavailable_when_new_features_are_off() {
    assert_eq!(available_accelerators().count(), 0);
    for kind in AcceleratorKind::ALL {
        assert!(!accelerator_available(kind), "{kind:?}");
        assert!(!accelerator_by_kind(kind).expect("descriptor").available(), "{kind:?}");
    }
}
