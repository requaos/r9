//! Hardware option projection, defaults and invariant integration tests.

#![forbid(unsafe_code)]

use r9_nixcfg::{MemoryLoader, NixCfgError, emit_configuration_nix, evaluate_node_config};

fn base_config(body: &str) -> String {
    format!(
        r#"
        {{ ... }}:
        {{
          networking = {{ sysname = "hw01"; domain = "glenda.r9"; }};
          mesh.authority = {{ enable = true; mode = "standalone"; }};
          system.stateVersion = "2026.12";
          {body}
        }}
        "#
    )
}

fn evaluate(body: &str, default_arch: &str) -> Result<r9_nixcfg::EvaluatedGeneration, NixCfgError> {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/configuration.nix", &base_config(body));
    evaluate_node_config(&loader, "/cfg/r9/configuration.nix", default_arch)
}

fn evaluate_ok(body: &str, default_arch: &str) -> r9_nixcfg::EvaluatedGeneration {
    evaluate(body, default_arch)
        .unwrap_or_else(|error| panic!("evaluation failed ({default_arch}): {error}\n{body}"))
}

fn expect_code(err: NixCfgError, code: &'static str) {
    match err {
        NixCfgError::SchemaInvariant { code: actual, .. } => assert_eq!(actual, code),
        other => panic!("expected [{code}], got {other:?}"),
    }
}

#[test]
fn hardware_defaults_follow_arch() {
    let x86 = evaluate_ok("", "x86_64");
    assert_eq!(x86.spec.hardware.platform, "q35");
    assert_eq!(x86.spec.hardware.dtb, None);
    assert!(x86.spec.hardware.extra_kernel_features.is_empty());
    assert!(x86.spec.hardware.kernel_features.is_empty());
    assert_eq!(x86.spec.hardware.drivers, Default::default());

    let arm = evaluate_ok("", "aarch64");
    assert_eq!(arm.spec.hardware.platform, "virt");

    let explicit = evaluate_ok(r#"system.arch = "arm64";"#, "x86_64");
    assert_eq!(explicit.spec.hardware.platform, "virt");

    let explicit_x86 = evaluate_ok(r#"system.arch = "amd64";"#, "aarch64");
    let rv2 = evaluate_ok(r#"system.arch = "riscv64";"#, "x86_64");
    assert_eq!(rv2.spec.hardware.platform, "orangepi_rv2");
    assert_eq!(rv2.spec.boot_loader.firmware, "opensbi");
    assert_eq!(rv2.spec.boot_activation.kernel_profile, "orangepi_rv2");
    assert_eq!(explicit_x86.spec.hardware.platform, "q35");
}

#[test]
fn hardware_canonical_json_contains_all_defaults() {
    let evaluated = evaluate_ok("", "x86_64");
    let value: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON");
    let hardware = &value["hardware"];
    assert_eq!(hardware["platform"], "q35");
    assert!(hardware["dtb"].is_null());
    assert_eq!(hardware["extraKernelFeatures"], serde_json::json!([]));
    assert_eq!(hardware["kernelFeatures"], serde_json::json!([]));
    let drivers = hardware["drivers"].as_object().expect("drivers object");
    assert_eq!(drivers.len(), 12);
    let expected_counts = [
        ("virt", 1),
        ("bus", 6),
        ("storage", 3),
        ("network", 8),
        ("serial", 1),
        ("irq", 2),
        ("soc", 6),
        ("gpu", 1),
        ("display", 7),
        ("npu", 1),
        ("media", 2),
        ("audio", 2),
    ];
    for (group, count) in expected_counts {
        let group_value = drivers[group].as_object().expect("driver group");
        assert_eq!(group_value.len(), count, "{group}");
        for leaf in group_value.values() {
            assert_eq!(leaf, &serde_json::json!({"enable": false}));
        }
    }
}

#[test]
fn raspi4b_hardware_projects_drivers_and_kernel_features() {
    let evaluated = evaluate_ok(
        r#"
        hardware = {
          platform = "raspi4b";
          dtb = "/boot/bcm2711-rpi-4-b.dtb";
          drivers = {
            bus = {
              dwcPcie.enable = true;
              usbHid.enable = true;
              xhci.enable = true;
            };
            storage.sdhci.enable = true;
            network = {
              dwmac4.enable = true;
              yt6801.enable = true;
              phyYt8531.enable = true;
              ap6256BtWpa.enable = true;
              brcmfmac.enable = true;
            };
            serial.uart16550.enable = true;
            display = {
              vc4.enable = true;
              v3d.enable = true;
            };
            audio.es8388.enable = true;
          };
          extraKernelFeatures = [ "drv-virtio" "drv-nvme" "drv-nvme" ];
        };
        "#,
        "aarch64",
    );
    let hardware = &evaluated.spec.hardware;
    assert_eq!(hardware.platform, "raspi4b");
    assert_eq!(hardware.dtb.as_deref(), Some("/boot/bcm2711-rpi-4-b.dtb"));
    assert_eq!(
        hardware.extra_kernel_features,
        vec!["drv-virtio".to_owned(), "drv-nvme".to_owned(), "drv-nvme".to_owned()]
    );
    assert_eq!(
        hardware.kernel_features,
        vec![
            "drv-ap6256-bt-wpa",
            "drv-brcmfmac",
            "drv-dwc-pcie",
            "drv-dwmac4",
            "drv-es8388",
            "drv-nvme",
            "drv-phy-yt8531",
            "drv-sdhci",
            "drv-uart16550",
            "drv-usb-hid",
            "drv-v3d",
            "drv-vc4-display",
            "drv-virtio",
            "drv-xhci",
            "drv-yt6801",
        ]
    );

    let value: serde_json::Value =
        serde_json::from_str(&evaluated.spec.to_canonical_json()).expect("canonical JSON");
    let hardware_json = &value["hardware"];
    assert_eq!(hardware_json["platform"], "raspi4b");
    assert_eq!(hardware_json["dtb"], "/boot/bcm2711-rpi-4-b.dtb");
    assert_eq!(hardware_json["drivers"]["bus"]["usbHid"]["enable"], true);
    assert_eq!(hardware_json["drivers"]["serial"]["uart16550"]["enable"], true);
    assert_eq!(hardware_json["drivers"]["media"]["bcm2711Hevc"]["enable"], false);
    assert_eq!(
        hardware_json["extraKernelFeatures"],
        serde_json::json!(["drv-virtio", "drv-nvme", "drv-nvme"])
    );
    assert_eq!(
        hardware_json["kernelFeatures"],
        serde_json::json!([
            "drv-ap6256-bt-wpa",
            "drv-brcmfmac",
            "drv-dwc-pcie",
            "drv-dwmac4",
            "drv-es8388",
            "drv-nvme",
            "drv-phy-yt8531",
            "drv-sdhci",
            "drv-uart16550",
            "drv-usb-hid",
            "drv-v3d",
            "drv-vc4-display",
            "drv-virtio",
            "drv-xhci",
            "drv-yt6801"
        ])
    );
}

#[test]
fn q35_and_orangepi5pro_are_valid_on_their_arches() {
    let q35 = evaluate_ok(
        r#"
        hardware = {
          platform = "q35";
          drivers = {
            virt.virtio.enable = true;
            storage.nvme.enable = true;
            serial.uart16550.enable = true;
            irq.gicv3Its.enable = true;
            audio.es8388.enable = true;
          };
        };
        "#,
        "x86_64",
    );
    assert_eq!(q35.spec.hardware.platform, "q35");
    assert_eq!(
        q35.spec.hardware.kernel_features,
        vec![
            "drv-es8388".to_owned(),
            "drv-gicv3-its".to_owned(),
            "drv-nvme".to_owned(),
            "drv-uart16550".to_owned(),
            "drv-virtio".to_owned(),
        ]
    );

    let orange = evaluate_ok(
        r#"
        hardware = {
          platform = "orangepi5pro";
          drivers = {
            soc = {
              rk3588.enable = true;
              rk3588Aux.enable = true;
              rk3588ThermalFan.enable = true;
            };
            network = {
              bcmGenet.enable = true;
              phyBcm54213.enable = true;
            };
            bus = {
              bcm2711Pcie.enable = true;
              bcm2711Bus.enable = true;
            };
            media = {
              bcm2711Hevc.enable = true;
              bcm2711Unicam.enable = true;
            };
            display.vc4.enable = true;
            display.v3d.enable = true;
            soc.bcm2711Aux.enable = true;
            audio.bcm2711Audio.enable = true;
          };
        };
        "#,
        "aarch64",
    );
    assert_eq!(orange.spec.hardware.platform, "orangepi5pro");
    assert!(orange.spec.hardware.kernel_features.contains(&"drv-rk3588-soc".to_owned()));
    assert!(orange.spec.hardware.kernel_features.contains(&"drv-bcm2711-audio".to_owned()));
}

#[test]
fn orange_pi_accelerator_drivers_default_off_and_project_independently() {
    let defaults = evaluate_ok(r#"hardware.platform = "orangepi5pro";"#, "aarch64");
    assert!(!defaults.spec.hardware.drivers.gpu.mali);
    assert!(!defaults.spec.hardware.drivers.display.vop2);
    assert!(!defaults.spec.hardware.drivers.display.rockchip_hdmi);
    assert!(!defaults.spec.hardware.drivers.display.rockchip_dp);
    assert!(!defaults.spec.hardware.drivers.display.lt8711uxd);
    assert!(!defaults.spec.hardware.drivers.npu.rknn);
    assert!(defaults.spec.hardware.kernel_features.is_empty());

    let cases = [
        ("hardware.drivers.gpu.mali.enable = true;", "drv-mali"),
        ("hardware.drivers.display.vop2.enable = true;", "drv-vop2"),
        ("hardware.drivers.display.rockchipHdmi.enable = true;", "drv-rockchip-hdmi"),
        ("hardware.drivers.display.rockchipDp.enable = true;", "drv-rockchip-dp"),
        ("hardware.drivers.display.lt8711uxd.enable = true;", "drv-lt8711uxd"),
        ("hardware.drivers.npu.rknn.enable = true;", "drv-rknn"),
    ];
    for (body, feature) in cases {
        let evaluated = evaluate_ok(body, "aarch64");
        assert_eq!(
            evaluated.spec.hardware.kernel_features,
            vec![feature.to_owned()],
            "{body}"
        );
        expect_code(
            evaluate(body, "x86_64").expect_err("x86_64 must reject aarch64 accelerators"),
            "E_HW_DRIVER_ARCH",
        );
    }

    let all_body = cases.iter().map(|(body, _)| *body).collect::<Vec<_>>().join("\n");
    let all = evaluate_ok(&all_body, "aarch64");
    assert!(all.spec.hardware.drivers.gpu.mali);
    assert!(all.spec.hardware.drivers.display.vop2);
    assert!(all.spec.hardware.drivers.display.rockchip_hdmi);
    assert!(all.spec.hardware.drivers.display.rockchip_dp);
    assert!(all.spec.hardware.drivers.display.lt8711uxd);
    assert!(all.spec.hardware.drivers.npu.rknn);
    assert_eq!(
        all.spec.hardware.kernel_features,
        vec![
            "drv-lt8711uxd".to_owned(),
            "drv-mali".to_owned(),
            "drv-rknn".to_owned(),
            "drv-rockchip-dp".to_owned(),
            "drv-rockchip-hdmi".to_owned(),
            "drv-vop2".to_owned(),
        ]
    );
}

#[test]
fn platform_arch_mismatch_is_rejected() {
    expect_code(
        evaluate(r#"hardware.platform = "raspi4b";"#, "x86_64").expect_err("must fail"),
        "E_HW_PLATFORM_ARCH",
    );
    expect_code(
        evaluate(r#"hardware.platform = "q35";"#, "aarch64").expect_err("must fail"),
        "E_HW_PLATFORM_ARCH",
    );
    expect_code(
        evaluate(r#"hardware.platform = "orangepi_rv2";"#, "aarch64").expect_err("must fail"),
        "E_HW_PLATFORM_ARCH",
    );
}

#[test]
fn driver_arch_mismatch_is_rejected() {
    expect_code(
        evaluate(
            r#"
            hardware = {
              platform = "virt";
              drivers.bus.bcm2711Pcie.enable = true;
            };
            "#,
            "x86_64",
        )
        .expect_err("must fail"),
        "E_HW_DRIVER_ARCH",
    );
    expect_code(
        evaluate(r#"hardware.drivers.irq.plic.enable = true;"#, "aarch64").expect_err("must fail"),
        "E_HW_DRIVER_ARCH",
    );
    expect_code(
        evaluate(r#"hardware.drivers.soc.k1.enable = true;"#, "x86_64").expect_err("must fail"),
        "E_HW_DRIVER_ARCH",
    );
}

#[test]
fn driver_dependency_violations_are_rejected() {
    expect_code(
        evaluate(r#"hardware.drivers.bus.usbHid.enable = true;"#, "x86_64")
            .expect_err("must fail"),
        "E_HW_DRIVER_DEP",
    );
    expect_code(
        evaluate(
            r#"
            hardware.drivers.network.yt6801.enable = true;
            hardware.drivers.bus.dwcPcie.enable = true;
            hardware.drivers.network.dwmac4.enable = true;
            "#,
            "x86_64",
        )
        .expect_err("must fail"),
        "E_HW_DRIVER_DEP",
    );
    expect_code(
        evaluate(
            r#"
            hardware.drivers.network.brcmfmac.enable = true;
            hardware.drivers.network.ap6256BtWpa.enable = true;
            "#,
            "x86_64",
        )
        .expect_err("must fail"),
        "E_HW_DRIVER_DEP",
    );
    let ok = evaluate_ok(
        r#"
        hardware.drivers.bus.usbHid.enable = true;
        hardware.drivers.bus.xhci.enable = true;
        "#,
        "x86_64",
    );
    assert_eq!(
        ok.spec.hardware.kernel_features,
        vec!["drv-usb-hid".to_owned(), "drv-xhci".to_owned()]
    );
}

#[test]
fn unknown_extra_kernel_feature_is_rejected() {
    expect_code(
        evaluate(
            r#"hardware.extraKernelFeatures = [ "drv-nvme" "drv-bogus" ];"#,
            "x86_64",
        )
        .expect_err("must fail"),
        "E_HW_UNKNOWN_FEATURE",
    );
}

#[test]
fn emitter_round_trips_nondefault_hardware() {
    let body = r#"
        hardware = {
          platform = "raspi4b";
          dtb = "/boot/bcm2711-rpi-4-b.dtb";
          drivers = {
            bus = {
              dwcPcie.enable = true;
              usbHid.enable = true;
              xhci.enable = true;
            };
            storage = {
              sdhci.enable = true;
              dwMshc.enable = false;
            };
            network = {
              dwmac4.enable = true;
              yt6801.enable = true;
              phyYt8531.enable = true;
              ap6256BtWpa.enable = true;
              brcmfmac.enable = true;
            };
            audio.es8388.enable = true;
          };
          extraKernelFeatures = [ "drv-nvme" "drv-simplefb" ];
        };
    "#;
    for (default_arch, explicit_arch) in [("aarch64", ""), ("x86_64", r#"system.arch = "arm64";"#)] {
        let body = format!("{explicit_arch}\n{body}");
        let original = evaluate_ok(&body, default_arch);
        let emitted = emit_configuration_nix(&original.spec);
        assert!(emitted.contains("  hardware = {\n"), "{emitted}");
        assert!(emitted.contains("    platform = \"raspi4b\";\n"), "{emitted}");
        assert!(emitted.contains("    dtb = \"/boot/bcm2711-rpi-4-b.dtb\";\n"), "{emitted}");
        assert!(
            emitted.contains("    extraKernelFeatures = [ \"drv-nvme\" \"drv-simplefb\" ];\n"),
            "{emitted}"
        );
        assert!(emitted.contains("      bus.usbHid.enable = true;\n"), "{emitted}");
        assert!(emitted.contains("      network.yt6801.enable = true;\n"), "{emitted}");
        assert!(!emitted.contains("dwMshc"), "{emitted}");
        assert!(!emitted.contains("virtio"), "{emitted}");

        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
        loader.insert("/cfg/r9/configuration.nix", &emitted);
        let reparsed =
            evaluate_node_config(&loader, "/cfg/r9/configuration.nix", default_arch).expect("reparse");
        assert_eq!(original.spec.hardware, reparsed.spec.hardware);
        assert_eq!(original.spec.to_canonical_json(), reparsed.spec.to_canonical_json());
    }
}

#[test]
fn emitter_round_trips_accelerator_drivers() {
    let body = r#"
        hardware = {
          platform = "orangepi5pro";
          drivers = {
            gpu.mali.enable = true;
            display = {
              simplefb.enable = true;
              vop2.enable = true;
              rockchipHdmi.enable = true;
              rockchipDp.enable = true;
              lt8711uxd.enable = true;
            };
            npu.rknn.enable = true;
          };
        };
    "#;
    let original = evaluate_ok(body, "aarch64");
    assert_eq!(
        original.spec.hardware.kernel_features,
        vec![
            "drv-lt8711uxd".to_owned(),
            "drv-mali".to_owned(),
            "drv-rknn".to_owned(),
            "drv-rockchip-dp".to_owned(),
            "drv-rockchip-hdmi".to_owned(),
            "drv-simplefb".to_owned(),
            "drv-vop2".to_owned(),
        ]
    );
    let emitted = emit_configuration_nix(&original.spec);
    for line in [
        "      gpu.mali.enable = true;\n",
        "      display.simplefb.enable = true;\n",
        "      display.vop2.enable = true;\n",
        "      display.rockchipHdmi.enable = true;\n",
        "      display.rockchipDp.enable = true;\n",
        "      display.lt8711uxd.enable = true;\n",
        "      npu.rknn.enable = true;\n",
    ] {
        assert!(emitted.contains(line), "missing {line:?} in:\n{emitted}");
    }

    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
    loader.insert("/cfg/r9/configuration.nix", &emitted);
    let reparsed = evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "aarch64")
        .expect("reparse");
    assert_eq!(original.spec.hardware, reparsed.spec.hardware);
    assert_eq!(original.spec.to_canonical_json(), reparsed.spec.to_canonical_json());
}

#[test]
fn emitter_omits_default_hardware() {
    for arch in ["x86_64", "aarch64"] {
        let evaluated = evaluate_ok("", arch);
        let emitted = emit_configuration_nix(&evaluated.spec);
        assert!(!emitted.contains("hardware = {"), "{arch}: {emitted}");
        assert!(!emitted.contains("hardware.platform"), "{arch}: {emitted}");
        assert!(!emitted.contains("hardware.drivers"), "{arch}: {emitted}");
    }
}

#[test]
fn wrong_hardware_leaf_types_are_rejected() {
    assert!(matches!(
        evaluate(r#"hardware.platform = 42;"#, "x86_64").expect_err("must fail"),
        NixCfgError::TypeMismatch { .. }
    ));
    assert!(matches!(
        evaluate(r#"hardware.dtb = 42;"#, "x86_64").expect_err("must fail"),
        NixCfgError::TypeMismatch { .. }
    ));
    assert!(matches!(
        evaluate(r#"hardware.drivers.bus.xhci.enable = "yes";"#, "x86_64")
            .expect_err("must fail"),
        NixCfgError::TypeMismatch { .. }
    ));
    assert!(matches!(
        evaluate(r#"hardware.extraKernelFeatures = "drv-nvme";"#, "x86_64")
            .expect_err("must fail"),
        NixCfgError::TypeMismatch { .. }
    ));
}
