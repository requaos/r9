{ fleetLib }:

let
  repoRootEnv = builtins.getEnv "R9_NIXCFG_REPO_ROOT";
  fixturesDir =
    if repoRootEnv == ""
    then ./fixtures
    else /. + (repoRootEnv + "/gates/nixcfg/fixtures");

  positive = [
    "valid-1a-seed-da.nix"
    "valid-1b-standalone.nix"
    "valid-2-join-gpu.nix"
    "valid-terminal-min.nix"
    "valid-fossil01.nix"
    "valid-venti01.nix"
    "valid-cpu01.nix"
    "valid-dmz-enroll.nix"
    "fleet-acme/da01.nix"
    "fleet-acme/fossil01.nix"
    "fleet-acme/venti01.nix"
    "fleet-acme/cpu01.nix"
    "fleet-acme/enroll01.nix"
    "valid-desktop-explicit-defaults.nix"
    "valid-desktop-disabled-custom.nix"
    "valid-desktop-preset-dark.nix"
    "valid-desktop-preset-light.nix"
    "valid-desktop-colors-all.nix"
    "valid-desktop-bounds-min.nix"
    "valid-desktop-bounds-max.nix"
    "valid-desktop-font-size-min.nix"
    "valid-desktop-long-paths.nix"
    "valid-desktop-plan9-font.nix"
    "valid-desktop-bindings-aliases.nix"
    "valid-desktop-bindings-112.nix"
    "valid-desktop-merge.nix"
    "valid-desktop-wheel-off.nix"
    "valid-desktop-startup-windows.nix"
    "valid-pkgs-layers.nix"
    "valid-desktop-mig-autowire.nix"
    "valid-boot-storage-full.nix"
    "valid-net-time-env.nix"
    "valid-sec-roads-mig.nix"
    "valid-bar-webfs-upas.nix"
    "valid-git-toolchain-users.nix"
    "valid-toolchain-cranelift.nix"
    "valid-toolchain-llvm-clang.nix"
    "valid-toolchain-pkgs-select.nix"
    "valid-service-enable-coverage.nix"
    "valid-desktop-ttf-font.nix"
    "valid-desktop-modern.nix"
    "valid-desktop-modern-3d.nix"
    "valid-desktop-appearance-all.nix"
    "valid-programs-rc-starship.nix"
    "valid-starship-desktop.nix"
    "valid-gfx05.nix"
    "valid-launch-base-hooks.nix"
    "valid-arch-x86_64.nix"
    "valid-arch-aarch64.nix"
    "valid-hardware-defaults.nix"
    "valid-hardware-virt.nix"
    "valid-hardware-q35.nix"
    "valid-hardware-raspi4b.nix"
    "valid-hardware-raspi4b-stripped.nix"
    "valid-hardware-orangepi5pro.nix"
    "valid-hardware-extra.nix"
    "valid-desktop-ornaments-enabled.nix"
    "valid-desktop-ornaments-bounds.nix"
    "valid-desktop-ornaments-dormant.nix"
    "valid-mesh-rbac-quotas.nix"
  ];

  negative = {
    "invalid-dmz-leak.nix" = "E_DMZ_PRIVILEGE_LEAK";
    "invalid-inline-psk.nix" = "E_INLINE_SECRET_FORBIDDEN";
    "invalid-venti-missing.nix" = "E_FOSSIL_MISSING_LOCAL_VENTI";
    "invalid-sysname.nix" = "E_INVALID_SYSNAME";
    "invalid-topology-conflict.nix" = "E_TOPOLOGY_CONFLICT";
    "invalid-topology-unset.nix" = "E_TOPOLOGY_UNSET";
    "invalid-ed25519-pub.nix" = "E_INVALID_ED25519_PUB_HEX";
    "invalid-token-file.nix" = "E_MISSING_TOKEN_FILE";
    "invalid-venti-partitions.nix" = "E_VENTI_MISSING_PARTITIONS";
    "invalid-fossil-partition.nix" = "E_FOSSIL_MISSING_PARTITION";
    "invalid-dmz-mode.nix" = "E_DMZ_REQUIRES_SUBORDINATE_MODE";
    "invalid-argv-limit.nix" = "E_ARGV_LIMIT_128B";
    "invalid-hook-name.nix" = "E_HOOK_NAME";
    "invalid-hook-reference.nix" = "E_HOOK_REFERENCE";
    "invalid-desktop-image-relative.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-root.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-dotdot.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-dot.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-empty-component.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-trailing-slash.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-control.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-image-1025.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-fit.nix" = "E_DESKTOP_FIT";
    "invalid-desktop-fit-case.nix" = "E_DESKTOP_FIT";
    "invalid-desktop-bg-color.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-preset.nix" = "E_DESKTOP_PRESET";
    "invalid-desktop-role-color-7.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-role-color-name.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-role-color-nonhex.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-border-17.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-border-negative.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-window-radius-257.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-window-radius-negative.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-menu-radius-65.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-menu-radius-negative.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-item-radius-33.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-item-gap-17.nix" = "E_DESKTOP_MENU_LAYOUT";
    "invalid-desktop-item-gap-negative.nix" = "E_DESKTOP_MENU_LAYOUT";
    "invalid-desktop-item-inset-17.nix" = "E_DESKTOP_MENU_LAYOUT";
    "invalid-desktop-item-inset-negative.nix" = "E_DESKTOP_MENU_LAYOUT";
    "invalid-desktop-item-bevel-thickness-0.nix" = "E_DESKTOP_BEVEL";
    "invalid-desktop-item-bevel-thickness-9.nix" = "E_DESKTOP_BEVEL";
    "invalid-desktop-track-radius-33.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-thumb-radius-33.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-window-bevel-border-0.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-window-bevel-border-1.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-menu-item-bg-color.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-first-appearance-shadow.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-first-bevel-border.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-first-window-menu-radius.nix" = "E_DESKTOP_RADIUS";
    "invalid-desktop-shadow-offset-129.nix" = "E_DESKTOP_SHADOW";
    "invalid-desktop-shadow-offset-y-129.nix" = "E_DESKTOP_SHADOW";
    "invalid-desktop-shadow-radius-65.nix" = "E_DESKTOP_SHADOW";
    "invalid-desktop-shadow-spread-33.nix" = "E_DESKTOP_SHADOW";
    "invalid-desktop-shadow-color.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-shadow-opacity-101.nix" = "E_DESKTOP_OPACITY";
    "invalid-desktop-window-opacity.nix" = "E_DESKTOP_OPACITY";
    "invalid-desktop-font-source.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-font-family.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-font-builtin-path.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-font-plan9-null.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-font-plan9-suffix.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-font-size-5.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-size-97.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-scale-0.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-scale-7.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-line-spacing-33.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-padding-negative.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-font-weight.nix" = "E_DESKTOP_FONT_WEIGHT";
    "invalid-desktop-binding-order.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-wheel.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-repeat.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-target-order.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-uppercase.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-no-equals.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-no-button.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-empty-target.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-whitespace.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-double-equals.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-binding-duplicate.nix" = "E_DESKTOP_BINDING_CONFLICT";
    "invalid-desktop-binding-conflict.nix" = "E_DESKTOP_BINDING_CONFLICT";
    "invalid-desktop-binding-113.nix" = "E_DESKTOP_BINDING_CONFLICT";
    "invalid-desktop-chord-window-251.nix" = "E_DESKTOP_CHORD_TIMING";
    "invalid-desktop-chord-slop-33.nix" = "E_DESKTOP_CHORD_TIMING";
    "invalid-desktop-scroll-zero.nix" = "E_DESKTOP_SCROLL";
    "invalid-desktop-scroll-negative.nix" = "E_DESKTOP_SCROLL";
    "invalid-desktop-scroll-string.nix" = "E_DESKTOP_SCROLL";
    "invalid-desktop-startup-command.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-x-offset.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-width-percent.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-label.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-workspace.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-count.nix" = "E_DESKTOP_STARTUP_WINDOW";
    "invalid-desktop-startup-first-order.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-disabled.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-first-all.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-first-fit-color.nix" = "E_DESKTOP_FIT";
    "invalid-desktop-first-bgcolor-preset.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-first-preset-role.nix" = "E_DESKTOP_PRESET";
    "invalid-desktop-first-role-border.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-first-border-shadow.nix" = "E_DESKTOP_BORDER";
    "invalid-desktop-first-shadow-color.nix" = "E_DESKTOP_SHADOW";
    "invalid-desktop-first-shadow-color-opacity.nix" = "E_DESKTOP_COLOR";
    "invalid-desktop-first-opacity-font.nix" = "E_DESKTOP_OPACITY";
    "invalid-desktop-first-family-path.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-first-path-builtin.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-first-plan9-null-metrics.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-first-suffix-metrics.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-first-metrics-weight.nix" = "E_DESKTOP_FONT_METRICS";
    "invalid-desktop-first-weight-binding.nix" = "E_DESKTOP_FONT_WEIGHT";
    "invalid-desktop-first-syntax-duplicate.nix" = "E_DESKTOP_BINDING";
    "invalid-desktop-first-conflict-chord.nix" = "E_DESKTOP_BINDING_CONFLICT";
    "invalid-desktop-first-chord-scroll.nix" = "E_DESKTOP_CHORD_TIMING";
    "invalid-pkg-unknown.nix" = "E_UNKNOWN_PKG";
    "invalid-initrd-forbidden-pkg.nix" = "E_INITRD_FORBIDDEN_PKG";
    "invalid-source-tree-pkg.nix" = "E_SOURCE_TREE_INVALID_PKG";
    "invalid-boot-root-missing-dev.nix" = "E_BOOT_ROOT_DEVICE_REQUIRED";
    "invalid-venti-budget-low.nix" = "E_VENTI_BUDGET_MIN";
    "invalid-env-var-name.nix" = "E_ENV_VAR_NAME";
    "invalid-sec-rbac-missing-policy.nix" = "E_RBAC_POLICY_REQUIRED";
    "invalid-roads-missing-issuer.nix" = "E_ROADS_ISSUER_REQUIRED";
    "invalid-discover-timeout-order.nix" = "E_DISCOVER_TIMEOUT_ORDER";
    "invalid-mig-rounds.nix" = "E_MIG_ROUNDS_RANGE";
    "invalid-bar-pos.nix" = "E_DESKTOP_BAR_POS";
    "invalid-webfs-redirects.nix" = "E_WEBFS_REDIRECTS";
    "invalid-git-geometric.nix" = "E_GIT_GEOMETRIC_FACTOR";
    "invalid-user-pkg.nix" = "E_UNKNOWN_PKG";
    "invalid-initrd-toolchain-pkg.nix" = "E_INITRD_FORBIDDEN_PKG";
    "invalid-source-tree-toolchain-pkg.nix" = "E_SOURCE_TREE_INVALID_PKG";
    "invalid-pkg-toolchain-unknown.nix" = "E_UNKNOWN_PKG";
    "invalid-desktop-font-ttf-null.nix" = "E_DESKTOP_FONT_SOURCE";
    "invalid-desktop-font-ttf-suffix.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-font-fallback-suffix.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-font-fallback-count.nix" = "E_DESKTOP_PATH";
    "invalid-desktop-font-fallback-path.nix" = "E_DESKTOP_PATH";
    "invalid-rc-line-editor.nix" = "E_RC_LINE_EDITOR";
    "invalid-rc-color.nix" = "E_RC_COLOR";
    "invalid-rc-path.nix" = "E_RC_PATH";
    "invalid-rc-history-path.nix" = "E_RC_PATH";
    "invalid-rc-suggest-source.nix" = "E_RC_SUGGEST_SOURCE";
    "invalid-rc-history-limit.nix" = "E_RC_HISTORY_LIMIT";
    "invalid-starship-mode.nix" = "E_STARSHIP_MODE";
    "invalid-starship-preset.nix" = "E_STARSHIP_PRESET";
    "invalid-starship-path.nix" = "E_STARSHIP_PATH";
    "invalid-starship-toml.nix" = "E_STARSHIP_TOML";
    "invalid-starship-timeout.nix" = "E_STARSHIP_TIMEOUT";
    "invalid-starship-palette.nix" = "E_STARSHIP_PALETTE";
    "invalid-starship-color.nix" = "E_STARSHIP_COLOR";
    "invalid-starship-module.nix" = "E_STARSHIP_MODULE";
    "invalid-starship-module-range.nix" = "E_STARSHIP_MODULE";
    "invalid-hw-platform-arch.nix" = "E_HW_PLATFORM_ARCH";
    "invalid-hw-driver-arch.nix" = "E_HW_DRIVER_ARCH";
    "invalid-hw-dep-usb-hid.nix" = "E_HW_DRIVER_DEP";
    "invalid-hw-dep-yt6801.nix" = "E_HW_DRIVER_DEP";
    "invalid-hw-dep-brcmfmac.nix" = "E_HW_DRIVER_DEP";
    "invalid-hw-unknown-feature.nix" = "E_HW_UNKNOWN_FEATURE";
    "invalid-desktop-ornaments-dwell-negative.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-dwell-high.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-tick-zero.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-tick-high.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-theme.nix" = "E_DESKTOP_ORNAMENT_THEME";
    "invalid-desktop-ornaments-pillar-ledges.nix" = "E_DESKTOP_ORNAMENT_PILLAR";
    "invalid-desktop-ornaments-pillar-fade.nix" = "E_DESKTOP_ORNAMENT_PILLAR";
    "invalid-desktop-ornaments-first-timing-theme.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-first-tick-theme.nix" = "E_DESKTOP_ORNAMENT_TIMING";
    "invalid-desktop-ornaments-first-theme-pillar.nix" = "E_DESKTOP_ORNAMENT_THEME";
    "invalid-desktop-ornaments-first-pillar-startup.nix" = "E_DESKTOP_ORNAMENT_PILLAR";
    "invalid-desktop-ornaments-first-scroll-timing.nix" = "E_DESKTOP_SCROLL";
    "invalid-desktop-ornaments-disabled.nix" = "E_DESKTOP_ORNAMENT_THEME";
  };

  # Native type / unknown-option rejections: never coded, never in `negative`.
  isolated = [
    "isolated/type-border-string.nix"
    "isolated/type-color-int.nix"
    "isolated/type-bindings-string.nix"
    "isolated/type-scroll-bool.nix"
    "isolated/type-wheel-enable-string.nix"
    "isolated/type-shadow-enable-string.nix"
    "isolated/type-image-path-literal.nix"
    "isolated/unknown-background-key.nix"
    "isolated/unknown-theme-key.nix"
    "isolated/unknown-color-role.nix"
    "isolated/unknown-shadow-key.nix"
    "isolated/unknown-font-key.nix"
    "isolated/unknown-input-key.nix"
    "isolated/unknown-scroll-key.nix"
    "isolated/unknown-wheel-key.nix"
    "isolated/unknown-desktop-key.nix"
    "isolated/unknown-shadow-key-false-mkif.nix"
    "isolated/unknown-theme-key-false-mkif.nix"
    "isolated/unknown-color-role-false-mkif.nix"
    "isolated/unknown-theme-key-false-ancestor-mkif.nix"
    "isolated/type-window-radius-string.nix"
    "isolated/type-window-bevel-string.nix"
    "isolated/type-menu-radius-string.nix"
    "isolated/type-menu-gap-string.nix"
    "isolated/type-item-bevel-thickness-string.nix"
    "isolated/type-scrollbar-radius-string.nix"
    "isolated/unknown-window-key.nix"
    "isolated/unknown-menu-key.nix"
    "isolated/unknown-item-bevel-key.nix"
    "isolated/unknown-scrollbar-key.nix"
    "isolated/unknown-ornaments-key.nix"
    "isolated/type-ornaments-enable-string.nix"
    "isolated/type-ornaments-dwell-string.nix"
    "isolated/type-ornaments-tick-bool.nix"
    "isolated/type-ornaments-theme-int.nix"
    "isolated/type-ornaments-pillar-ledges-bool.nix"
    "isolated/type-ornaments-pillar-fade-int.nix"
    "isolated/type-ornaments-vine-sway-string.nix"
  ];

  fleetNodes = import ./fixtures/fleet-acme;

  evalNode = arch: name: fleetLib.evalR9Node {
    module = fixturesDir + "/${name}";
    inherit arch;
  };

  negativeCodes = arch: name:
    builtins.map
      (assertion: assertion.code)
      (builtins.filter
        (assertion: !assertion.assertion)
        (evalNode arch name).config.system.assertions);

  matrixFor = arch: {
    positive = builtins.listToAttrs (map
      (name: {
        inherit name;
        value = builtins.toJSON (evalNode arch name).spec;
      })
      positive);

    negative = builtins.listToAttrs (map
      (name: {
        inherit name;
        value = {
          success = (builtins.tryEval
            (builtins.deepSeq (evalNode arch name).spec true)).success;
          codes = negativeCodes arch name;
        };
      })
      (builtins.attrNames negative));
  };

  # `codes` is null when the assertions themselves cannot be forced.
  isolatedFor = arch: builtins.listToAttrs (map
    (name: {
      inherit name;
      value =
        let
          spec = builtins.tryEval (builtins.deepSeq (evalNode arch name).spec true);
          codes = builtins.tryEval
            (let value = negativeCodes arch name; in builtins.deepSeq value value);
        in
        {
          inherit (spec) success;
          codes = if codes.success then codes.value else null;
        };
    })
    isolated);

  fleetFor = arch: fleetLib.evalR9Fleet {
    domain = "acme.r9";
    inherit arch;
    nodes = fleetNodes;
  };

  caA = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
  caB = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";

  authority = sysname: {
    networking = {
      inherit sysname;
      domain = "acme.r9";
    };
    mesh.authority = {
      enable = true;
      mode = "standalone";
      rootCaPub = caA;
    };
    system.stateVersion = "2026.12";
  };

  join = sysname: {
    networking = {
      inherit sysname;
      domain = "acme.r9";
    };
    mesh.join = {
      enable = true;
      rootCaPub = caA;
    };
    system.stateVersion = "2026.12";
  };

  withDomain = domain: base: base // {
    networking = base.networking // { inherit domain; };
  };

  withIpv4 = address: base: base // {
    networking = base.networking // {
      interfaces.ether0.ipv4 = {
        inherit address;
        gateway = null;
      };
    };
  };

  withAuthorityPin = rootCaPub: base: base // {
    mesh = base.mesh // {
      authority = base.mesh.authority // { inherit rootCaPub; };
    };
  };

  withJoinPin = rootCaPub: base: base // {
    mesh = base.mesh // {
      join = base.mesh.join // { inherit rootCaPub; };
    };
  };

  withRequestedGroups = requestedGroups: base: base // {
    mesh = base.mesh // {
      join = base.mesh.join // { inherit requestedGroups; };
    };
  };

  fossil = sysname: join sysname // {
    services.fossil = {
      enable = true;
      partition = "/dev/sdC0/fossil";
    };
  };

  fleetNegativeCases = {
    "no-authority" = {
      nodes = {
        j1 = join "j1";
        j2 = join "j2";
      };
      expected = "E_FLEET_NO_AUTHORITY";
    };

    "duplicate-sysname" = {
      nodes = {
        a = authority "da01";
        b = authority "da01";
      };
      expected = "E_FLEET_DUP_SYSNAME";
    };

    "duplicate-ipv4" = {
      nodes = {
        a = withIpv4 "10.0.0.2/24" (authority "da01");
        b = withIpv4 "10.0.0.2/24" (join "node02");
      };
      expected = "E_FLEET_DUP_IPV4";
    };

    "domain-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withDomain "other.r9" (join "node02");
      };
      expected = "E_FLEET_DOMAIN_MISMATCH";
    };

    "authority-pin-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withAuthorityPin caB (authority "da02");
      };
      expected = "E_FLEET_CA_PIN_MISMATCH";
    };

    "join-pin-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withJoinPin caB (join "node02");
      };
      expected = "E_FLEET_CA_PIN_MISMATCH";
    };

    "unknown-group" = {
      nodes = {
        a = authority "da01";
        b = withRequestedGroups [ "nope" ] (join "node02");
      };
      expected = "E_FLEET_UNKNOWN_GROUP";
    };

    "orphan-fossil" = {
      nodes = {
        a = authority "da01";
        b = fossil "fossil02";
      };
      expected = "E_FLEET_NO_VENTI_PROVIDER";
    };
  };

  fleetNegativeFor = arch: builtins.mapAttrs
    (_name: case:
      let diagnostics = fleetLib.evalR9FleetDiagnostics {
        domain = "acme.r9";
        inherit arch;
        nodes = case.nodes;
      };
      in
      {
        ok = diagnostics.ok;
        errors = diagnostics.errors;
        expected = case.expected;
      })
    fleetNegativeCases;

in
{
  inherit positive negative isolated fleetNodes evalNode negativeCodes matrixFor isolatedFor
    fleetFor fleetNegativeFor;
  registry = { inherit positive negative isolated; };
}
