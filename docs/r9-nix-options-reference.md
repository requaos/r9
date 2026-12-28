# Plan r9 Nix Option Reference

Generated mechanically from `OPTION_ROOT` in `sys/src/lib/r9-nixcfg/src/schema/` and the option declarations in `nix/modules/r9-node-options.nix` and `nix/modules/r9/*.nix`.

Total leaf options: **471** (Nix declared == Rust `OPTION_ROOT` == projected into `normalizedSpec`).

| Domain | Leaf options |
| :--- | ---: |
| `system` | 9 |
| `hardware` | 43 |
| `boot` | 24 |
| `environment` | 4 |
| `networking` | 8 |
| `time` | 3 |
| `mesh` | 27 |
| `security` | 8 |
| `services` | 202 |
| `programs` | 141 |
| `users` | 2 |

## system (9)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `system.activationContinueOnError` | list of str | [  ] | [E_HOOK_REFERENCE] | hooks.manifest continue column: a failing hook that does not stop the activation. |
| `system.activationScripts` | attrs of str | { } | [E_HOOK_NAME] | Written to hooks/system.activationScripts/<name>, run by boot-activate in name order. |
| `system.arch` | enum ("x86_64" \| "amd64" \| "aarch64" \| "arm64" \| "riscv64") | arch (x86_64, aarch64, or riscv64) | [E_INVALID_ARCH] | Selects amd64/arm64 package tree, manifest arch= and bootfile. |
| `system.autoUpgrade.allowReboot` | bool | false | — | Projected into canonical spec and generation digest. |
| `system.autoUpgrade.enable` | bool | false | — | Emits r9-cfg-agent daemon watching /n/dom/<domain>/nodes/<sysname>.nix. |
| `system.pkgIndex` | null or str | null | — | Signed R9PKG01 index consumed by generation package resolution. |
| `system.pkgIndexPubkey` | null or str | null | — | Trusted Ed25519 package index public key for R9PKG01 verification. |
| `system.rootfsScore` | null or str | null | — | Manifest rootfs=, r9.rootfs menu key and rootfs.vac artifact. |
| `system.stateVersion` | str | required | — | Pinned in canonical spec and generation digest. |

## hardware (43)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `hardware.drivers.audio.bcm2711Audio.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.audio.es8388.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.bcm2711Bus.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.bcm2711Pcie.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.dwc2.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.dwcPcie.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.usbHid.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.bus.xhci.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.lt8711uxd.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.rockchipDp.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.rockchipHdmi.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.simplefb.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.v3d.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.vc4.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.display.vop2.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.gpu.mali.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.irq.gicv3Its.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.irq.plic.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.media.bcm2711Hevc.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.media.bcm2711Unicam.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.ap6256BtWpa.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.bcmGenet.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.brcmfmac.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.dwmac4.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.k1Emac.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.phyBcm54213.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.phyYt8531.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.network.yt6801.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.npu.rknn.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.serial.uart16550.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.bcm2711Aux.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.k1.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.k1Aux.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.rk3588.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.rk3588Aux.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.soc.rk3588ThermalFan.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.storage.dwMshc.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.storage.nvme.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.storage.sdhci.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.drivers.virt.virtio.enable` | bool | false | [E_HW_DRIVER_ARCH], [E_HW_DRIVER_DEP] | Projected into canonical spec and generation digest. |
| `hardware.dtb` | null or str | null | — | Device tree blob path projected into the generation boot artifacts. |
| `hardware.extraKernelFeatures` | list of str | [  ] | [E_HW_UNKNOWN_FEATURE] | Appended to kernelFeatures for kernel config build. |
| `hardware.platform` | enum ("virt" \| "q35" \| "raspi3b" \| "raspi4b" \| "orangepi5pro" \| "orangepi_rv2") | aarch64 ? "virt" : "q35" | [E_HW_PLATFORM_ARCH] | Selects platform hardware model, dtb and driver feature set. |

## boot (24)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `boot.debug.aeadLoopback` | bool | false | — | Rendered in svc/plan9.ini.frag debug fields. |
| `boot.debug.console` | enum ("uart" \| "fbcons" \| "both") | "uart" | — | Rendered in svc/plan9.ini.frag debug fields. |
| `boot.debug.flags` | list of str | [  ] | — | Rendered in svc/plan9.ini.frag debug fields. |
| `boot.debug.smp` | int | 2 | [E_BOOT_SMP_RANGE] | Rendered in svc/plan9.ini.frag debug fields. |
| `boot.disks.devices` | attrs of attrs | { } | — | Projected into canonical spec and generation digest. |
| `boot.initrd.packages` | list of str | r9pkgs.profile_packages boot.initrd.profile | [E_UNKNOWN_PKG], [E_INITRD_FORBIDDEN_PKG], [E_INITRD_MISSING_BOOT] | Resolved initrd package set written to pkgs.lock/initrd.paq. |
| `boot.initrd.profile` | enum ("local" \| "net" \| "install") | "local" | [E_INITRD_MISSING_BOOT] | Selects initrd package profile used by pkgs.lock/initrd.paq build. |
| `boot.kernelParams` | list of str | [  ] | [E_ARGV_LIMIT_128B] | Manifest kernel= and plan9.ini [gen] kernel parameter lines. |
| `boot.kernelProfile` | str | aarch64 ? "virt" : "q35" | — | Projected into canonical spec and generation digest. |
| `boot.loader.firmware` | enum ("bios" \| "uefi" \| "virt" \| "opensbi") | aarch64 ? "virt" : "uefi" | — | Projected into canonical spec and generation digest. |
| `boot.loader.maxGenerations` | int | 10 | — | Projected into canonical spec and generation digest. |
| `boot.loader.partition` | str | "/dev/sdC0/9fat" | — | Projected into canonical spec and generation digest. |
| `boot.nvram.partition` | str | "/dev/sdC0/r9nvram" | — | Manifest nvram= and plan9.ini r9.nvram= keys. |
| `boot.nvram.unlockPolicy` | enum ("passphrase" \| "platform-seed" \| "ephemeral" \| "dual-operator") | company-seed ? dual-operator : join ? platform-seed : passphrase | [E_INVALID_UNLOCK_POLICY] | Projected into canonical spec; nvram-seal policy input. |
| `boot.postBootCommands` | list of str | [  ] | — | Written to hooks/<phase>; run by boot-activate in its phase (hooks.manifest). |
| `boot.preActivationCommands` | list of str | [  ] | — | Written to hooks/<phase>; run by boot-activate in its phase (hooks.manifest). |
| `boot.root.budgetMiB` | int | 64 | — | Rendered as svc/plan9.ini.frag fossilbudget=. |
| `boot.root.device` | null or str | null | [E_BOOT_ROOT_DEVICE_REQUIRED] | Rendered as svc/plan9.ini.frag bootargs=fossil!<device>. |
| `boot.root.indexDevice` | null or str | null | — | Rendered as svc/plan9.ini.frag bootargs isect suffix. |
| `boot.root.method` | enum ("fossil" \| "paqfs" \| "net") | fossil.enable && fossil.partition != null ? "fossil" : "paqfs" | [E_BOOT_ROOT_DEVICE_REQUIRED] | Rendered as svc/plan9.ini.frag bootargs= mode. |
| `boot.service` | enum ("terminal" \| "cpu") | "terminal" | — | Projected into canonical spec and generation digest; names the rc init runs. |
| `boot.swap.encrypted` | bool | true | — | Projected into canonical spec and generation digest. |
| `boot.swap.partition` | null or str | null | — | Projected into canonical spec and generation digest. |
| `boot.swap.ramTierMiB` | int | 64 | — | Projected into canonical spec and generation digest. |

## environment (4)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `environment.namespace.extraBinds` | list of str | [  ] | [E_NAMESPACE_LINE] | Written to svc/namespace.extra. |
| `environment.sourceTrees` | list of str | r9pkgs.role_source_trees { desktopEnable; ttfFont; starshipEnable } | [E_UNKNOWN_PKG], [E_SOURCE_TREE_INVALID_PKG] | Resolved source package trees into the generation payload. |
| `environment.systemPackages` | list of str | r9pkgs.base_system_packages ++ roleSystemPackages | [E_UNKNOWN_PKG] | Resolved via R9PKG01 index into generation sw/bin and pkgs.lock. |
| `environment.variables` | attrs of str | { } | [E_ENV_VAR_NAME] | Written to svc/env.seed as key=value lines. |

## networking (8)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `networking.dhcp.enable` | bool | false | — | Projected into canonical spec and generation digest. |
| `networking.domain` | str | required | — | Manifest domain=, discover/domd/enrollsrv/crlsync unit arguments. |
| `networking.interfaces` | attrs | { } | — | Projected into canonical spec and generation digest. |
| `networking.ipv6.slaac` | bool | true | — | Projected into canonical spec and generation digest. |
| `networking.nameservers` | list of str | [  ] | — | Projected into canonical spec and generation digest. |
| `networking.ndb.extraLines` | list of str | [  ] | — | Projected into canonical spec and generation digest. |
| `networking.requireNoLegacy` | bool | true | — | Projected into canonical spec and generation digest. |
| `networking.sysname` | str | required | [E_INVALID_SYSNAME] | Manifest sysname=, boot menu, agent watch path and unit inputs. |

## time (3)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `time.ntp.enable` | bool | true | — | Projected into canonical spec and generation digest. |
| `time.ntp.servers` | list of str | [  ] | — | Projected into canonical spec and generation digest. |
| `time.timeZone` | str | "UTC" | [E_INVALID_TIMEZONE] | Written to svc/timezone. |

## mesh (27)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `mesh.authority.activeSigningKid` | int | "company-seed" ? 2 : 1 | — | Passed to the domd -k unit argument. |
| `mesh.authority.attenuatedGroups` | list of str | [  ] | [E_DMZ_PRIVILEGE_LEAK] | Written to svc/dmz-enroll.cfg groups line. |
| `mesh.authority.clusterPskRef` | null or str | null | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec and generation digest. |
| `mesh.authority.crlValidityHours` | int | 168 | — | Projected into canonical spec and generation digest. |
| `mesh.authority.enable` | bool | false | [E_TOPOLOGY_CONFLICT], [E_TOPOLOGY_UNSET] | Emits domd, exportfs.dom and beacon.dom units. |
| `mesh.authority.fleetNodesDir` | null or str | null | — | Projected into canonical spec and generation digest. |
| `mesh.authority.mode` | enum ("company-seed" \| "standalone" \| "subordinate-enroll") | "standalone" | [E_INVALID_AUTH_MODE], [E_DMZ_REQUIRES_SUBORDINATE_MODE] | Selects authority validation profile; projected into spec. |
| `mesh.authority.rootCaPub` | null or str | null | [E_INVALID_ED25519_PUB_HEX] | Package-index signature key fallback when join rootCaPub is unset. |
| `mesh.discover.autoMountDom` | bool | true | — | Projected into canonical spec and generation digest. |
| `mesh.discover.deadAfterSec` | int | 330 | [E_DISCOVER_TIMEOUT_ORDER] | Passed to discover --dead-after. |
| `mesh.discover.enable` | bool | true | — | Emits discover daemon unit. |
| `mesh.discover.meshScale` | null or str | null | — | Rendered as svc/plan9.ini.frag meshscale=. |
| `mesh.discover.softUnionMounts` | bool | true | — | Projected into canonical spec and generation digest. |
| `mesh.discover.unhealthyAfterSec` | int | 30 | [E_DISCOVER_TIMEOUT_ORDER] | Passed to discover --unhealthy-after. |
| `mesh.join.authorityEndpoints` | list of str | [ "ff02::9:9!9999" "239.9.9.9!9999" ] | — | Projected into canonical spec and generation digest. |
| `mesh.join.bundleFile` | null or str | null | — | Projected into canonical spec and generation digest. |
| `mesh.join.enable` | bool | false | [E_TOPOLOGY_CONFLICT], [E_TOPOLOGY_UNSET] | Projected into canonical spec; enables join-mode validation. |
| `mesh.join.enrollmentMethod` | enum ("interactive-sas" \| "token-file" \| "offline-bundle") | "interactive-sas" | [E_INVALID_ENROLL_METHOD], [E_MISSING_TOKEN_FILE] | Projected into canonical spec and generation digest. |
| `mesh.join.requestedGroups` | list of str | [  ] | — | Projected into canonical spec and generation digest. |
| `mesh.join.rootCaPub` | null or str | null | [E_INVALID_ED25519_PUB_HEX] | Package-index signature key fallback. |
| `mesh.join.tokenFile` | null or str | null | [E_MISSING_TOKEN_FILE] | Projected into canonical spec and generation digest. |
| `mesh.rbac.federation` | attrs | { } | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest. |
| `mesh.rbac.policySeq` | str | "0" | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest as a full-width decimal string. |
| `mesh.rbac.principalOverrides` | attrs | { } | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest. |
| `mesh.rbac.quotaProfiles` | attrs | { } | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest. |
| `mesh.rbac.roles` | attrs | { } | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest. |
| `mesh.rbac.scopes` | attrs | { } | [E_RBAC_QUOTA] | Projected into canonical spec and generation digest. |

## security (8)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `security.factotum.autoReloadCrl` | bool | true | — | Projected into canonical spec/digest; security policy input. |
| `security.factotum.residentProfile` | null or str | null | — | Projected into canonical spec/digest; security policy input. |
| `security.factotum.supervise` | bool | true | — | Projected into canonical spec/digest; security policy input. |
| `security.factotum.vaultPath` | null or str | null | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec/digest; security policy input. |
| `security.rbac.enable` | bool | false | [E_RBAC_POLICY_REQUIRED] | Projected into canonical spec/digest; security policy input. |
| `security.rbac.membershipPath` | null or str | null | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec/digest; security policy input. |
| `security.rbac.policyPath` | null or str | null | [E_RBAC_POLICY_REQUIRED], [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec/digest; security policy input. |
| `security.rbac.trustKeyPath` | null or str | null | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec/digest; security policy input. |

## services (202)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `services.audio.enable` | bool | services.desktop.enable | — | Allows beacon.audio (when exportSink) and mux default unit. |
| `services.audio.exportSink` | bool | false | — | Emits beacon.audio unit when audio is enabled. |
| `services.audio.hwDelayMs` | int | 12 | — | audiomux sink=local:0:0:<hwDelayMs> argument. |
| `services.audio.instance` | str | networking.sysname | — | beacon.audio -r audio:<instance>. |
| `services.audio.mux.bufferMs` | int | 20 | — | Maps to audiomux speed/channels/sink arguments. |
| `services.audio.mux.channels` | int | 2 | [E_AUDIO_CHANNELS] | Maps to audiomux speed/channels/sink arguments. |
| `services.audio.mux.enable` | bool | services.audio.enable | — | Emits audiomux daemon unit. |
| `services.audio.mux.sampleRate` | int | 48000 | [E_AUDIO_SAMPLE_RATE] | Maps to audiomux speed/channels/sink arguments. |
| `services.ccAgent.enable` | enum ("auto" \| "always" \| "never") | "auto" | — | always: r9-cc unit; auto: svc/ccAgent.auto; never: none. |
| `services.chat.enable` | bool | false | — | Emits chat-rs daemon unit. |
| `services.chat.srvName` | str | "chat" | — | Projected into canonical spec and generation digest. |
| `services.cpu.enable` | bool | false | — | Emits beacon.cpu and exportfs.cpu/migd units as applicable. |
| `services.cpu.exportRoot` | str | "/" | — | exportfs.cpu -r argument. |
| `services.cpu.migration.cutoverDeadlineMs` | int | 2000 | — | Projected into canonical spec and generation digest. |
| `services.cpu.migration.enable` | bool | true | — | Emits migd daemon and beacon.mig units when CPU is enabled. |
| `services.cpu.migration.evacuateOnDrain` | bool | true | — | Projected into canonical spec and generation digest. |
| `services.cpu.migration.listenAddr` | str | "0.0.0.0:17039" | — | migd --listen argument. |
| `services.cpu.migration.maxConcurrentIn` | int | 4 | — | Projected into canonical spec and generation digest. |
| `services.cpu.migration.maxPreCopyRounds` | int | 8 | [E_MIG_ROUNDS_RANGE] | Projected into canonical spec and generation digest. |
| `services.cpu.migration.mode` | enum ("live" \| "sim") | "live" | — | migd --live or --sim flag. |
| `services.cpu.migration.stopAndCopyThresholdPages` | int | 256 | — | Projected into canonical spec and generation digest. |
| `services.cpu.requiredGroups` | list of str | [ "compute" ] | — | Projected beacon group labels/GIDs; resolved through the directory. |
| `services.crlsync.enable` | bool | mesh.join.enable | — | Emits crlsync daemon unit. |
| `services.crlsync.keyFile` | null or str | null | — | Maps to the crlsync -k argument. |
| `services.crlsync.pollIntervalSec` | int | 60 | — | Maps to crlsync -i and source arguments. |
| `services.crlsync.sources` | list of str | [  ] | — | Maps to crlsync -i and source arguments. |
| `services.crlsync.targetPath` | str | "/cfg/r9/revoked.roar" | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec and generation digest. |
| `services.desktop.autoLaunch` | list of str | [ "acme" ] | — | Encoded as autolaunch lines in svc/desktop.cfg. |
| `services.desktop.background.color` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.background.fit` | str | "cover" | [E_DESKTOP_FIT] | Projected into canonical spec and generation digest. |
| `services.desktop.background.image` | null or str | null | [E_DESKTOP_PATH] | Projected into canonical spec and generation digest. |
| `services.desktop.bar.dateFormat` | str | "%Y-%m-%d %H:%M" | — | Maps to bar unit arguments. |
| `services.desktop.bar.enable` | bool | false | — | Emits bar daemon unit. |
| `services.desktop.bar.position` | str | "br" | [E_DESKTOP_BAR_POS] | Maps to bar unit arguments. |
| `services.desktop.bar.separator` | str | " \| " | — | Maps to bar unit arguments. |
| `services.desktop.bar.showSwap` | bool | true | — | Maps to bar unit arguments. |
| `services.desktop.bar.showSysstat` | bool | true | — | Maps to bar unit arguments. |
| `services.desktop.bar.width` | int | 0 | — | Maps to bar unit arguments. |
| `services.desktop.effects.dropShadow.color` | str | "#000000" | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.enable` | bool | false | — | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.offsetX` | int | 4 | [E_DESKTOP_SHADOW] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.offsetY` | int | 6 | [E_DESKTOP_SHADOW] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.opacity` | int | 35 | [E_DESKTOP_OPACITY] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.radius` | int | 8 | [E_DESKTOP_SHADOW] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.dropShadow.spread` | int | 0 | [E_DESKTOP_SHADOW] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.windowOpacity.focused` | int | 100 | [E_DESKTOP_OPACITY] | Projected into canonical spec and generation digest. |
| `services.desktop.effects.windowOpacity.unfocused` | int | 100 | [E_DESKTOP_OPACITY] | Projected into canonical spec and generation digest. |
| `services.desktop.enable` | bool | false | — | Emits rio unit and svc/desktop.cfg. |
| `services.desktop.exportRemoteRio` | bool | false | — | Emits beacon.rio unit. |
| `services.desktop.fbcons.enable` | bool | false | — | Emits fbcons daemon unit. |
| `services.desktop.fbcons.font` | null or str | null | — | Projected into canonical spec and generation digest. |
| `services.desktop.input.mouse.bindings` | list of str | [  ] | [E_DESKTOP_BINDING], [E_DESKTOP_BINDING_CONFLICT] | Projected into canonical spec and generation digest. |
| `services.desktop.input.mouse.chordSlopPx` | int | 4 | [E_DESKTOP_CHORD_TIMING] | Projected into canonical spec and generation digest. |
| `services.desktop.input.mouse.chordWindowMs` | int | 55 | [E_DESKTOP_CHORD_TIMING] | Projected into canonical spec and generation digest. |
| `services.desktop.input.scroll.followsPointer` | bool | true | — | Projected into canonical spec and generation digest. |
| `services.desktop.input.scroll.invert` | bool | false | — | Projected into canonical spec and generation digest. |
| `services.desktop.input.scroll.linesPerStep` | int or str | 1 | [E_DESKTOP_SCROLL] | Projected into canonical spec and generation digest. |
| `services.desktop.input.scroll.wheel.enable` | bool | true | — | Projected into canonical spec and generation digest. |
| `services.desktop.ornaments.defaultTheme` | str | "by-label" | [E_DESKTOP_ORNAMENT_THEME] | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.ornaments.dwellDelayMs` | int | 10000 | [E_DESKTOP_ORNAMENT_TIMING] | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.ornaments.enable` | bool | false | — | Encoded as ornaments.enable in svc/desktop.cfg when non-default; opts into living window ornaments. |
| `services.desktop.ornaments.growthTickMs` | int | 125 | [E_DESKTOP_ORNAMENT_TIMING] | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.ornaments.pillarFade` | str | "bayer-dither" | [E_DESKTOP_ORNAMENT_PILLAR] | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.ornaments.pillarLedges` | str | "windows" | [E_DESKTOP_ORNAMENT_PILLAR] | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.ornaments.vineSway` | bool | false | — | Written to svc/desktop.cfg as ornaments.<key> when non-default. |
| `services.desktop.plumber.enable` | bool | services.desktop.enable | — | Emits plumber unit and svc/plumbing. |
| `services.desktop.plumber.enableR9Enroll` | bool | true | — | Written to svc/plumbing. |
| `services.desktop.plumber.extraRules` | list of str | [  ] | — | Written to svc/plumbing. |
| `services.desktop.plumber.rulesFiles` | list of str | [ "/sys/lib/plumb/basic" ] | — | Written to svc/plumbing. |
| `services.desktop.shell.font.antialias` | bool | false | — | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.fallbackPaths` | list of str | [  ] | [E_DESKTOP_PATH] | Written as repeated shell.font.fallbackPaths lines in svc/desktop.cfg. |
| `services.desktop.shell.font.family` | str | "mono" | [E_DESKTOP_FONT_SOURCE] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.lineSpacing` | int | 2 | [E_DESKTOP_FONT_METRICS] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.padding` | int | 6 | [E_DESKTOP_FONT_METRICS] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.path` | null or str | null | [E_DESKTOP_PATH], [E_DESKTOP_FONT_SOURCE] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.scale` | int | 2 | [E_DESKTOP_FONT_METRICS] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.size` | int | 0 | [E_DESKTOP_FONT_METRICS] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.source` | str | "builtin" | [E_DESKTOP_FONT_SOURCE] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.font.weight` | str | "normal" | [E_DESKTOP_FONT_WEIGHT] | Projected into canonical spec and generation digest. |
| `services.desktop.shell.trueColor` | bool | true | — | Written as shell.trueColor in svc/desktop.cfg and exports COLORTERM=truecolor. |
| `services.desktop.startupWindows` | list of attrsets | [  ] | [E_DESKTOP_STARTUP_WINDOW] | Encoded as startupWindow lines in svc/desktop.cfg. |
| `services.desktop.theme.borderWidth` | int | 4 | [E_DESKTOP_BORDER] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.cursor` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.desktop` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.focusBorder` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.gpuPlaceholder` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.idleBorder` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuBorder` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuHover` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuHoverText` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuItemBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.menuText` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.pointerFill` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.pointerOutline` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.scrollBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.scrollRule` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.scrollThumb` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.selectionBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.selectionFg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.sweep` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.titleBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.titleFocused` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.titleIdle` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.vdbarActive` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.vdbarBadge` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.vdbarBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.vdbarTab` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.vdbarText` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.windowBg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.windowBgUnfocused` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.colors.windowFg` | null or str | null | [E_DESKTOP_COLOR] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.cornerRadius` | int | 0 | [E_DESKTOP_RADIUS] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.itemBevel.enable` | bool | false | — | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.itemBevel.thickness` | int | 1 | [E_DESKTOP_BEVEL] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.itemCornerRadius` | int | 0 | [E_DESKTOP_RADIUS] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.itemGap` | int | 0 | [E_DESKTOP_MENU_LAYOUT] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.menu.itemInset` | int | 0 | [E_DESKTOP_MENU_LAYOUT] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.preset` | str | "plan9-classic" | [E_DESKTOP_PRESET] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.scrollbar.thumbCornerRadius` | int | 0 | [E_DESKTOP_RADIUS] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.scrollbar.trackCornerRadius` | int | 0 | [E_DESKTOP_RADIUS] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.window.bevel.enable` | bool | false | [E_DESKTOP_BORDER] | Projected into canonical spec and generation digest. |
| `services.desktop.theme.window.cornerRadius` | int | 0 | [E_DESKTOP_RADIUS] | Projected into canonical spec and generation digest. |
| `services.desktop.vdbar.enable` | bool | true | — | Encoded as vdbar flag in svc/desktop.cfg. |
| `services.desktop.vdbar.localWorkspaces` | int | 4 | — | Encoded as workspaces in svc/desktop.cfg. |
| `services.desktop.windowManager` | enum ("rio-gpui") | "rio-gpui" | — | Projected into canonical spec and desktop.cfg source. |
| `services.dmz.edge.enable` | bool | false | — | Emits dmz-edge unit and svc/dmz-edge.cfg. |
| `services.dmz.enroll.enable` | bool | false | [E_DMZ_REQUIRES_SUBORDINATE_MODE], [E_DMZ_PRIVILEGE_LEAK] | Emits dmz-enroll unit and svc/dmz-enroll.cfg. |
| `services.dmz.web.enable` | bool | false | — | Emits dmz-web unit and svc/dmz-web.cfg. |
| `services.enrollsrv.certTtlHours` | int | 720 | — | Maps to enrollsrv serve addr=/lifetime= arguments. |
| `services.enrollsrv.enable` | bool | services.dmz.enroll.enable | — | Emits enrollsrv daemon unit. |
| `services.enrollsrv.listenAddr` | str | "tcp!*!17038" | — | Maps to enrollsrv serve addr=/lifetime= arguments. |
| `services.enrollsrv.ticketStorePath` | str | "/cfg/r9/enroll/tickets" | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec; enrollsrv unit emitted when enabled. |
| `services.fossil.beacon.enable` | bool | true | — | Beacon metadata for beacon.fossil (with fossil unit). |
| `services.fossil.beacon.instance` | str | "main" | — | beacon.fossil -r fossil:<instance>. |
| `services.fossil.beacon.requiredGroups` | list of str | [  ] | — | Projected beacon group metadata. |
| `services.fossil.beacon.tags` | list of str | [ "qtleased" "bulkpage" ] | — | beacon.fossil -t tag CSV. |
| `services.fossil.budgetMiB` | int | 64 | [E_FOSSIL_BUDGET_MIN] | fossilsrv --budget. |
| `services.fossil.ctlPath` | str | "/adm/ctl" | [E_FOSSIL_RBAC_KEY_REQUIRED] | fossilsrv --ctl argument. |
| `services.fossil.enable` | bool | false | [E_FOSSIL_MISSING_PARTITION], [E_FOSSIL_MISSING_LOCAL_VENTI] | Emits fossil (fossilsrv) and beacon.fossil units plus svc/fossil.cfg. |
| `services.fossil.indexPartition` | null or str | null | — | fossilsrv --index and svc/plan9.ini.frag isect suffix. |
| `services.fossil.listenAddr` | str | "tcp!*!564" | — | fossilsrv --listen and svc/fossil.cfg listen. |
| `services.fossil.partition` | null or str | null | [E_FOSSIL_MISSING_PARTITION], [E_BOOT_ROOT_DEVICE_REQUIRED] | fossilsrv --dev and svc/fossil.cfg fsys main config. |
| `services.fossil.rbacKey` | null or str | null | [E_FOSSIL_RBAC_KEY_REQUIRED] | fossilsrv --rbac/--rbac-key arguments. |
| `services.fossil.rbacPolicy` | null or str | null | [E_FOSSIL_RBAC_KEY_REQUIRED] | fossilsrv --rbac/--rbac-key arguments. |
| `services.fossil.snapshotInterval` | str | "15m" | — | Written to svc/fossil.cfg snaptime -s. |
| `services.fossil.ventiTarget` | str | services.venti.enable ? "local" : "discover" | [E_FOSSIL_MISSING_LOCAL_VENTI] | Written to svc/fossil.cfg fsys main venti. |
| `services.gpu.devices` | list of int | [ 0 ] | — | Projected into canonical spec and generation digest. |
| `services.gpu.enable` | bool | false | — | Emits beacon.gpu unit. |
| `services.gpu.headless` | bool | !services.desktop.enable | — | Adds venus,headless tag to beacon.gpu. |
| `services.gpu.inferDaemon.enable` | bool | false | — | Emits r9-infer daemon unit when GPU is enabled. |
| `services.gpu.requiredGroups` | list of str | [ "gpu" ] | — | Projected beacon group labels/GIDs; resolved through the directory. |
| `services.r9sl.enable` | bool | false | — | Emits r9sl unit and svc/r9sl.cfg. |
| `services.r9sl.initramfs` | str | "/boot/linux/initramfs-waybridge.cpio.zst" | — | Written to svc/r9sl.cfg and r9sl unit arguments. |
| `services.r9sl.kernel` | str | aarch64 ? "/boot/linux/Image" : "/boot/linux/bzImage" | — | Written to svc/r9sl.cfg and r9sl unit arguments. |
| `services.r9sl.memoryMiB` | int | 4096 | — | Written to svc/r9sl.cfg and r9sl unit arguments. |
| `services.r9sl.seamlessWayland` | bool | true | — | Written to svc/r9sl.cfg and r9sl unit arguments. |
| `services.r9sl.sharedMounts` | attrs of str | { r9host = "/usr"; } | — | Written as --share arguments and svc/r9sl.cfg lines. |
| `services.r9sl.vcpus` | int | 4 | — | Written to svc/r9sl.cfg and r9sl unit arguments. |
| `services.rexec.dom` | null or str | null | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.enable` | bool | false | [E_REXEC_CONFIG] | Emits listen1 plus per-call rexexec only when enabled; disabled by default so TCP 17009 is not opened. |
| `services.rexec.epochFloor` | int | 1 | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.listenAddr` | str | "tcp!*!17009" | [E_REXEC_CONFIG] | listen1 address for the per-call rexexec listener. |
| `services.rexec.nodeDigest` | null or str | null | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.profile` | null or str | null | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.publication` | null or str | null | [E_INLINE_SECRET_FORBIDDEN], [E_REXEC_CONFIG] | Absolute protected-profile/trust paths passed to per-call rexexec; projected into canonical spec and generation digest. |
| `services.rexec.receipt` | null or str | null | [E_INLINE_SECRET_FORBIDDEN], [E_REXEC_CONFIG] | Absolute protected-profile/trust paths passed to per-call rexexec; projected into canonical spec and generation digest. |
| `services.rexec.rpc` | null or str | null | [E_INLINE_SECRET_FORBIDDEN], [E_REXEC_CONFIG] | Absolute protected-profile/trust paths passed to per-call rexexec; projected into canonical spec and generation digest. |
| `services.rexec.service` | enum ("rexec") | "rexec" | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.uid` | null or str | null | [E_INVALID_UID], [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.user` | null or str | null | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.rexec.witness` | null or str | null | [E_REXEC_CONFIG] | Passed to per-call rexexec canonical argv; projected into canonical spec and generation digest. |
| `services.roads.crlPublishIntervalSec` | int | 300 | — | Projected into canonical spec and generation digest. |
| `services.roads.enable` | bool | false | [E_ROADS_ISSUER_REQUIRED] | Emits roadssrv daemon unit. |
| `services.roads.issuerUrl` | null or str | null | [E_ROADS_ISSUER_REQUIRED] | Projected into canonical spec and generation digest. |
| `services.roads.listenAddr` | str | "tcp!*!17044" | — | roadssrv --listen argument. |
| `services.roads.storePath` | str | "/cfg/r9/roads" | [E_INLINE_SECRET_FORBIDDEN] | Projected into canonical spec and generation digest. |
| `services.upas.enable` | bool | false | — | Emits upas unit and svc/upas.cfg. |
| `services.upas.faceDict` | str | "/lib/face/.dict" | — | Written to svc/upas.cfg. |
| `services.upas.imap.enable` | bool | false | — | Emits upas-imap daemon unit (with upas enabled). |
| `services.upas.imap.listenAddr` | str | "tcp!*!143" | — | upas-imap --listen and svc/upas.cfg imap.listenAddr. |
| `services.upas.maildir` | str | "/mail/box" | — | Written to svc/upas.cfg. |
| `services.upas.smtp.enable` | bool | false | — | Written to svc/upas.cfg smtp.enable. |
| `services.venti.arenas` | list of str | [  ] | [E_VENTI_MISSING_PARTITIONS] | ventisrv --dev first arena and svc/venti.cfg arenas lines. |
| `services.venti.beacon.enable` | bool | true | — | Beacon metadata for beacon.venti (with venti unit). |
| `services.venti.beacon.instance` | str | "main" | — | beacon.venti -r venti:<instance>. |
| `services.venti.beacon.requiredGroups` | list of str | [  ] | — | Projected beacon group metadata. |
| `services.venti.beacon.tags` | list of str | [ "blake3" "zstd" ] | — | beacon.venti -t tag CSV. |
| `services.venti.bloomMiB` | int | 256 | — | Projected into canonical spec and generation digest. |
| `services.venti.budgetMiB` | int | 64 | [E_VENTI_BUDGET_MIN] | Projected into canonical spec and generation digest. |
| `services.venti.compression` | enum ("zstd:1" \| "zstd:3" \| "zstd:9" \| "none") | "zstd:3" | [E_INVALID_COMPRESSION] | Written to svc/venti.cfg compression. |
| `services.venti.enable` | bool | false | [E_VENTI_MISSING_PARTITIONS] | Emits venti (ventisrv) and beacon.venti units plus svc/venti.cfg. |
| `services.venti.gcInterval` | str | "24h" | — | Projected into canonical spec and generation digest. |
| `services.venti.index` | list of str | [  ] | [E_VENTI_MISSING_PARTITIONS] | ventisrv --index first isect and svc/venti.cfg isect lines. |
| `services.venti.listenAddr` | str | "tcp!*!17034" | — | ventisrv --listen argument and beacon port. |
| `services.venti.trimEnable` | bool | true | — | Projected into canonical spec and generation digest. |
| `services.webfs.enable` | bool | services.desktop.enable | — | Emits webfs daemon unit. |
| `services.webfs.maxRedirects` | int | 10 | [E_WEBFS_REDIRECTS] | Projected into canonical spec and generation digest. |
| `services.webfs.mountPoint` | str | "/mnt/web" | — | Maps to webfs -m/-s/-A unit arguments. |
| `services.webfs.srvName` | null or str | "webfs" | — | Maps to webfs -m/-s/-A unit arguments. |
| `services.webfs.timeoutMs` | int | 30000 | — | Projected into canonical spec and generation digest. |
| `services.webfs.userAgent` | str | "r9-webfs/1.0" | — | Maps to webfs -m/-s/-A unit arguments. |

## programs (141)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `programs.gfx05.enable` | bool | false | — | Auto-wires the gfx05 package (GFX-05's program); no unit. |
| `programs.git.allowFullRepack` | bool | false | — | Written to svc/git.cfg. |
| `programs.git.defaultBranch` | str | "main" | — | Written to svc/git.cfg. |
| `programs.git.enable` | bool | true | — | Writes svc/git.cfg and auto-wires r9-git package. |
| `programs.git.geometricFactor` | int | 2 | [E_GIT_GEOMETRIC_FACTOR] | Written to svc/git.cfg. |
| `programs.git.packCacheMiB` | int | 16 | [E_GIT_PACK_CACHE] | Written to svc/git.cfg. |
| `programs.git.userEmail` | null or str | null | — | Written to svc/git.cfg. |
| `programs.git.userName` | null or str | null | — | Written to svc/git.cfg. |
| `programs.rc.autosuggest.enable` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.autosuggest.sources` | list of str | [ "history" "completion" ] | [E_RC_SUGGEST_SOURCE] | Written to svc/rc.cfg. |
| `programs.rc.completions.dirs` | list of str | [ "/lib/rc/completions" ] | [E_RC_PATH] | Written to svc/rc.cfg. |
| `programs.rc.completions.enable` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.completions.menu` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.enable` | bool | true | — | Emits svc/rc.cfg for interactive rc when enabled. |
| `programs.rc.history.enable` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.history.ignoreDuplicates` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.history.ignoreSpace` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.history.maxEntries` | int | 10000 | [E_RC_HISTORY_LIMIT] | Written to svc/rc.cfg. |
| `programs.rc.history.path` | null or str | null | [E_RC_PATH] | Written to svc/rc.cfg. |
| `programs.rc.lineEditor` | enum ("auto" \| "raw" \| "cooked") | "auto" | [E_RC_LINE_EDITOR] | Written to svc/rc.cfg. |
| `programs.rc.syntaxHighlight.colors.commandInvalid` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.commandValid` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.comment` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.error` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.keyword` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.menuSelectedBg` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.menuSelectedFg` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.operator` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.redirect` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.string` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.suggestion` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.colors.variable` | null or str | null | [E_RC_COLOR] | Projected into canonical spec and generation digest. |
| `programs.rc.syntaxHighlight.enable` | bool | true | — | Written to svc/rc.cfg. |
| `programs.rc.trueColor` | bool | true | — | Written to svc/rc.cfg. |
| `programs.starship.configPath` | null or str | null | [E_STARSHIP_PATH] | Serialized to svc/starship.toml. |
| `programs.starship.enable` | bool | false | — | Auto-wires r9-starship and emits svc/starship.toml and svc/starship.rc. |
| `programs.starship.extraToml` | null or str | null | [E_STARSHIP_TOML] | Serialized to svc/starship.toml. |
| `programs.starship.mode` | enum ("daemon" \| "oneshot") | "daemon" | [E_STARSHIP_MODE] | Selects daemon unit vs oneshot prompt execution. |
| `programs.starship.preset` | null or str | null | [E_STARSHIP_PRESET] | Serialized to svc/starship.toml. |
| `programs.starship.settings.addNewline` | bool | true | — | Serialized to svc/starship.toml. |
| `programs.starship.settings.commandTimeoutMs` | int | 500 | [E_STARSHIP_TIMEOUT] | Serialized to svc/starship.toml. |
| `programs.starship.settings.custom` | attrs of attrs | { } | [E_STARSHIP_MODULE] | Serialized to svc/starship.toml. |
| `programs.starship.settings.envVar` | attrs of attrs | { } | [E_STARSHIP_MODULE] | Serialized to svc/starship.toml. |
| `programs.starship.settings.format` | null or str | null | — | Serialized to svc/starship.toml. |
| `programs.starship.settings.modules.character.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.character.errorSymbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.character.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.character.successSymbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.cmdDuration.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.cmdDuration.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.cmdDuration.minTime` | int | 2000 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.cmdDuration.showMilliseconds` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.cmdDuration.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.homeSymbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.readOnly` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.readOnlyStyle` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.substitutions` | attrs of str | { } | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.truncateToRepo` | bool | true | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.truncationLength` | int | 3 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.directory.truncationSymbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.onlyAttached` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitBranch.truncationLength` | int | 0 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.ahead` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.behind` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.conflicted` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.deleted` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.diverged` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.modified` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.renamed` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.staged` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.stashed` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.gitStatus.untracked` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.hostname.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.hostname.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.hostname.sshOnly` | bool | true | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.hostname.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.hostname.trimAt` | int | 0 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.jobs.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.jobs.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.jobs.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.jobs.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.jobs.threshold` | int | 1 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.memoryUsage.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.memoryUsage.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.memoryUsage.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.memoryUsage.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.memoryUsage.threshold` | int | 75 | [E_STARSHIP_MODULE] | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.impureMsg` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.pureMsg` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.nixShell.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Generation.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Generation.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Generation.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Generation.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Mesh.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Mesh.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Mesh.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.r9Mesh.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.detectExtensions` | list of str | [ "rs" ] | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.detectFiles` | list of str | [ "Cargo.toml" ] | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.rust.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.status.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.status.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.status.mapSymbol` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.status.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.status.symbol` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.time.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.time.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.time.style` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.time.timeFormat` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.time.use12hr` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.username.disabled` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.username.format` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.username.showAlways` | bool | false | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.username.styleRoot` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.modules.username.styleUser` | null or str | null | — | Projected into canonical spec and generation digest. |
| `programs.starship.settings.palette` | null or str | null | [E_STARSHIP_PALETTE] | Serialized to svc/starship.toml. |
| `programs.starship.settings.palettes` | attrs of attrs | { } | [E_STARSHIP_COLOR] | Serialized to svc/starship.toml. |
| `programs.starship.settings.rightFormat` | null or str | null | — | Serialized to svc/starship.toml. |
| `programs.toolchain.apexSysroot` | str | "/sys/lib/apex" | — | Projected into canonical spec/digest; toolchain metadata. |
| `programs.toolchain.clangEnable` | bool | false | — | Projected into canonical spec/digest; toolchain metadata. |
| `programs.toolchain.enable` | bool | false | — | Projected into canonical spec/digest; toolchain metadata. |
| `programs.toolchain.pipeProcMacros` | bool | true | — | Projected into canonical spec/digest; toolchain metadata. |
| `programs.toolchain.rustcBackend` | enum ("cranelift" \| "llvm") | "cranelift" | — | Projected into canonical spec/digest; toolchain metadata. |
| `programs.toolchain.vendorDir` | str | "/sys/src/r9/vendor" | — | Projected into canonical spec/digest; toolchain metadata. |

## users (2)

| Option path | Type | Default | Validation `[E_*]` | r9-rebuild effect |
| :--- | :--- | :--- | :--- | :--- |
| `users.principals` | attrs | { } | [E_INVALID_UID] | Projected identity map with full-width canonical decimal UID strings. |
| `users.users` | attrs | { } | [E_UNKNOWN_PKG] | User packages contribute to generation package set; profiles projected. |

Type-level validation codes `[E_INVALID_ARCH]`, `[E_INVALID_AUTH_MODE]`, `[E_INVALID_ENROLL_METHOD]`, `[E_INVALID_UNLOCK_POLICY]`, and `[E_INVALID_COMPRESSION]` are reported by `r9-nixcfg` and mirrored as Nix option-type rejections.
