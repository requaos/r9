# Host-side Nixpkgs `lib.evalModules` mirror of sys/src/lib/r9-nixcfg/src/schema.rs.
# Enforces 1:1 schema, default, and [E_*] invariant parity for `nix flake check`.
{ config, lib, arch ? "x86_64", ... }:

let
  inherit (lib)
    mkEnableOption
    mkOption
    types
    ;

  r9pkgs = import ../pkgs/r9pkgs.nix;

  hardwareLib = import ../lib/hardware.nix { inherit lib; };

  normalizePackages = xs: lib.sort (a: b: a < b) (lib.unique xs);

  roleSystemPackages = r9pkgs.role_system_packages {
    cpuEnable = config.services.cpu.enable;
    rexecEnable = config.services.rexec.enable;
    cpuMigrationEnable = config.services.cpu.migration.enable;
    gpuEnable = config.services.gpu.enable;
    gpuInferEnable = config.services.gpu.enable && config.services.gpu.inferDaemon.enable;
    ventiEnable = config.services.venti.enable;
    fossilEnable = config.services.fossil.enable;
    desktopEnable = config.services.desktop.enable;
    desktopPlumberEnable = config.services.desktop.plumber.enable;
    desktopExportRioEnable = config.services.desktop.exportRemoteRio;
    roadsEnable = config.services.roads.enable;
    enrollsrvEnable = config.services.enrollsrv.enable;
    crlsyncEnable = config.services.crlsync.enable;
    webfsEnable = config.services.webfs.enable;
    upasEnable = config.services.upas.enable;
    desktopBarEnable = config.services.desktop.bar.enable;
    desktopFbconsEnable = config.services.desktop.fbcons.enable;
    audioMuxEnable = config.services.audio.mux.enable;
    audioExportSinkEnable = config.services.audio.exportSink;
    chatEnable = config.services.chat.enable;
    r9slEnable = config.services.r9sl.enable;
    ccAgentAlways = config.services.ccAgent.enable == "always";
    autoUpgradeEnable = config.system.autoUpgrade.enable;
    meshAuthorityEnable = config.mesh.authority.enable;
    discoverEnable = config.mesh.discover.enable;
    dmzWebEnable = config.services.dmz.web.enable;
    dmzEnrollEnable = config.services.dmz.enroll.enable;
    dmzEdgeEnable = config.services.dmz.edge.enable;
    gitEnable = config.programs.git.enable;
    starshipEnable = config.programs.starship.enable;
    gfx05Enable = config.programs.gfx05.enable;
    userPackages = lib.concatMap (user: user.packages) (builtins.attrValues config.users.users);
  };

  toolchainSystemPackages = r9pkgs.toolchain_system_packages {
    enable = config.programs.toolchain.enable;
    rustcBackend = config.programs.toolchain.rustcBackend;
    clangEnable = config.programs.toolchain.clangEnable;
  };

  roleInitrdPackages =
    lib.optionals config.services.fossil.enable [ "fossilsrv" ];

  roleSourceTrees = r9pkgs.role_source_trees {
    desktopEnable = config.services.desktop.enable;
    ttfFont = config.services.desktop.shell.font.source == "ttf";
    starshipEnable = config.programs.starship.enable;
  };

  normalizedInitrdPackages =
    normalizePackages (config.boot.initrd.packages ++ roleInitrdPackages);
  normalizedSystemPackages =
    normalizePackages
      (config.environment.systemPackages ++ roleSystemPackages ++ toolchainSystemPackages);
  normalizedSourceTrees =
    normalizePackages (config.environment.sourceTrees ++ roleSourceTrees);

  packageAssertions = [
    {
      code = "E_UNKNOWN_PKG";
      assertion =
        builtins.all r9pkgs.has_package (
          config.boot.initrd.packages
          ++ config.environment.systemPackages
          ++ config.environment.sourceTrees
        );
      message = "package name not found in r9pkgs catalog";
    }
    {
      code = "E_INITRD_FORBIDDEN_PKG";
      assertion =
        builtins.all
          (name:
            !(r9pkgs.has_package name)
            || r9pkgs.allowed_in_layer "initrd" name
            || (config.boot.initrd.profile == "install" && name == "r9-rebuild"))
          config.boot.initrd.packages;
      message = "boot.initrd.packages entry is not permitted in the initrd layer";
    }
    {
      code = "E_SOURCE_TREE_INVALID_PKG";
      assertion =
        builtins.all
          (name: !(r9pkgs.has_package name) || r9pkgs.allowed_in_layer "source" name)
          config.environment.sourceTrees;
      message = "environment.sourceTrees entry is not a source-layer package";
    }
    {
      code = "E_INITRD_MISSING_BOOT";
      assertion =
        builtins.elem "boot" config.boot.initrd.packages
        && (
          !(config.services.fossil.enable && config.boot.initrd.profile == "local")
          || builtins.elem "fossilsrv" config.boot.initrd.packages
        );
      message = "boot.initrd.packages must include boot and, for the local profile with fossil enabled, fossilsrv";
    }
  ];

  normalizedArch =
    if config.system.arch == "amd64" then "x86_64"
    else if config.system.arch == "arm64" then "aarch64"
    else config.system.arch;

  # An activation script's name: one path component under the generation's
  # hooks/, and one word on the console (r9-nixcfg: E_HOOK_NAME).
  hookNameOk = name:
    builtins.stringLength name >= 1 && builtins.stringLength name <= 64
    && name != "." && name != ".."
    && builtins.match "[A-Za-z0-9._-]*" name != null;

  # A system.activationContinueOnError entry names a hook this
  # configuration has (r9-nixcfg: E_HOOK_REFERENCE).
  hookReferenceOk = reference:
    if reference == "boot.preActivationCommands" then
      config.boot.preActivationCommands != [ ]
    else if reference == "boot.postBootCommands" then
      config.boot.postBootCommands != [ ]
    else
      lib.hasPrefix "system.activationScripts/" reference
      && builtins.elem (lib.removePrefix "system.activationScripts/" reference)
        (builtins.attrNames config.system.activationScripts);

  hookAssertions = [
    {
      code = "E_HOOK_NAME";
      assertion = builtins.all hookNameOk (builtins.attrNames config.system.activationScripts);
      message = "system.activationScripts names must be 1..=64 chars of [A-Za-z0-9._-], neither '.' nor '..'";
    }
    {
      code = "E_HOOK_REFERENCE";
      assertion = builtins.all hookReferenceOk config.system.activationContinueOnError;
      message = "system.activationContinueOnError entries must name a hook: boot.preActivationCommands, boot.postBootCommands or system.activationScripts/<name>";
    }
  ];

in
{
  imports = [
    ./r9/boot-storage.nix
    ./r9/network-time.nix
    ./r9/security-mesh.nix
    ./r9/desktop-apps.nix
    ./r9/programs-users.nix
    ./r9/hardware.nix
  ];

  options = {
    system = {
      stateVersion = mkOption {
        type = types.str;
        example = "2026.12";
        description = "Stateful on-disk layout version pin (r9nvram, Venti, Fossil).";
      };

      arch = mkOption {
        type = types.enum [ "x86_64" "amd64" "aarch64" "arm64" "riscv64" ];
        default = arch;
        description = "Target Plan r9 CPU architecture.";
      };

      rootfsScore = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional 64-hex BLAKE3 Venti vac rootfs score.";
      };

      pkgIndex = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "/cfg/r9/pkgs.idx";
        description = "Signed R9PKG01 package index path, local or /n/dom/<dom>/pkgs/<arch>.idx.";
      };

      pkgIndexPubkey = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
        description = "Optional trusted Ed25519 package index public key (64 hex characters).";
      };

      autoUpgrade = {
        enable = mkEnableOption "QTLEASED centralized fleet pull watcher";
        allowReboot = mkOption {
          type = types.bool;
          default = false;
          description = "Allow automatic reboot when boot.kernelParams change.";
        };
      };

      activationScripts = mkOption {
        type = types.attrsOf types.str;
        default = { };
        description = "Named rc scripts run at activation in name order: after the generation's binaries are bound, before its units start.";
      };

      activationContinueOnError = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Hooks whose failure does not stop the activation: boot.preActivationCommands, boot.postBootCommands or system.activationScripts/<name>.";
      };

      assertions = mkOption {
        type = types.listOf (types.submodule {
          options = {
            assertion = mkOption { type = types.bool; };
            code = mkOption { type = types.str; };
            message = mkOption { type = types.str; };
          };
        });
        internal = true;
        default = [ ];
        description = "Structured [E_*] schema invariant assertions matching r9-nixcfg.";
      };

      build.normalizedSpec = mkOption {
        type = types.attrs;
        internal = true;
        readOnly = true;
        description = "Canonical JSON-serializable projection compared against r9-nixcfg.";
        default =
          let
            failedAssertions = builtins.filter (a: !a.assertion) config.system.assertions;
            throwMsg = lib.concatMapStringsSep "\n" (a: "[${a.code}] ${a.message}") failedAssertions;
            authoritySpec = {
              enable = config.mesh.authority.enable;
              mode = config.mesh.authority.mode;
              rootCaPub = config.mesh.authority.rootCaPub;
              activeSigningKid = config.mesh.authority.activeSigningKid;
              clusterPskRef = config.mesh.authority.clusterPskRef;
              crlValidityHours = config.mesh.authority.crlValidityHours;
              fleetNodesDir = config.mesh.authority.fleetNodesDir;
              attenuatedGroups = config.mesh.authority.attenuatedGroups;
            };
            joinSpec = {
              enable = config.mesh.join.enable;
              authorityEndpoints = config.mesh.join.authorityEndpoints;
              rootCaPub = config.mesh.join.rootCaPub;
              enrollmentMethod = config.mesh.join.enrollmentMethod;
              tokenFile = config.mesh.join.tokenFile;
              bundleFile = config.mesh.join.bundleFile;
              requestedGroups = config.mesh.join.requestedGroups;
            };
          in
          if failedAssertions != [ ] then
            throw "r9-node-options schema validation failed:\n${throwMsg}"
          else
            {
              stateVersion = config.system.stateVersion;
              arch = normalizedArch;
              rootfsScore = config.system.rootfsScore;
              autoUpgrade = config.system.autoUpgrade.enable;
              sysname = config.networking.sysname;
              domain = config.networking.domain;
              requireNoLegacy = config.networking.requireNoLegacy;
              nvramPartition = config.boot.nvram.partition;
              unlockPolicy = config.boot.nvram.unlockPolicy;
              kernelParams = config.boot.kernelParams;

              hardware = {
                platform = config.hardware.platform;
                dtb = config.hardware.dtb;
                drivers = {
                  virt = {
                    virtio = { enable = config.hardware.drivers.virt.virtio.enable; };
                  };
                  bus = {
                    dwcPcie = { enable = config.hardware.drivers.bus.dwcPcie.enable; };
                    bcm2711Pcie = { enable = config.hardware.drivers.bus.bcm2711Pcie.enable; };
                    bcm2711Bus = { enable = config.hardware.drivers.bus.bcm2711Bus.enable; };
                    xhci = { enable = config.hardware.drivers.bus.xhci.enable; };
                    usbHid = { enable = config.hardware.drivers.bus.usbHid.enable; };
                    dwc2 = { enable = config.hardware.drivers.bus.dwc2.enable; };
                  };
                  storage = {
                    nvme = { enable = config.hardware.drivers.storage.nvme.enable; };
                    sdhci = { enable = config.hardware.drivers.storage.sdhci.enable; };
                    dwMshc = { enable = config.hardware.drivers.storage.dwMshc.enable; };
                  };
                  network = {
                    dwmac4 = { enable = config.hardware.drivers.network.dwmac4.enable; };
                    yt6801 = { enable = config.hardware.drivers.network.yt6801.enable; };
                    phyYt8531 = { enable = config.hardware.drivers.network.phyYt8531.enable; };
                    k1Emac = { enable = config.hardware.drivers.network.k1Emac.enable; };
                    bcmGenet = { enable = config.hardware.drivers.network.bcmGenet.enable; };
                    phyBcm54213 = { enable = config.hardware.drivers.network.phyBcm54213.enable; };
                    ap6256BtWpa = { enable = config.hardware.drivers.network.ap6256BtWpa.enable; };
                    brcmfmac = { enable = config.hardware.drivers.network.brcmfmac.enable; };
                  };
                  serial = {
                    uart16550 = { enable = config.hardware.drivers.serial.uart16550.enable; };
                  };
                  irq = {
                    gicv3Its = { enable = config.hardware.drivers.irq.gicv3Its.enable; };
                    plic = { enable = config.hardware.drivers.irq.plic.enable; };
                  };
                  soc = {
                    rk3588 = { enable = config.hardware.drivers.soc.rk3588.enable; };
                    rk3588Aux = { enable = config.hardware.drivers.soc.rk3588Aux.enable; };
                    rk3588ThermalFan = { enable = config.hardware.drivers.soc.rk3588ThermalFan.enable; };
                    k1 = { enable = config.hardware.drivers.soc.k1.enable; };
                    k1Aux = { enable = config.hardware.drivers.soc.k1Aux.enable; };
                    bcm2711Aux = { enable = config.hardware.drivers.soc.bcm2711Aux.enable; };
                  };
                  gpu = {
                    mali = { enable = config.hardware.drivers.gpu.mali.enable; };
                  };
                  display = {
                    simplefb = { enable = config.hardware.drivers.display.simplefb.enable; };
                    vc4 = { enable = config.hardware.drivers.display.vc4.enable; };
                    v3d = { enable = config.hardware.drivers.display.v3d.enable; };
                    vop2 = { enable = config.hardware.drivers.display.vop2.enable; };
                    rockchipHdmi = { enable = config.hardware.drivers.display.rockchipHdmi.enable; };
                    rockchipDp = { enable = config.hardware.drivers.display.rockchipDp.enable; };
                    lt8711uxd = { enable = config.hardware.drivers.display.lt8711uxd.enable; };
                  };
                  npu = {
                    rknn = { enable = config.hardware.drivers.npu.rknn.enable; };
                  };
                  media = {
                    bcm2711Hevc = { enable = config.hardware.drivers.media.bcm2711Hevc.enable; };
                    bcm2711Unicam = { enable = config.hardware.drivers.media.bcm2711Unicam.enable; };
                  };
                  audio = {
                    es8388 = { enable = config.hardware.drivers.audio.es8388.enable; };
                    bcm2711Audio = { enable = config.hardware.drivers.audio.bcm2711Audio.enable; };
                  };
                };
                extraKernelFeatures = config.hardware.extraKernelFeatures;
                kernelFeatures = hardwareLib.kernelFeatures
                  config.hardware.drivers
                  config.hardware.extraKernelFeatures;
              };

              system = {
                stateVersion = config.system.stateVersion;
                arch = normalizedArch;
                rootfsScore = config.system.rootfsScore;
                pkgIndex = config.system.pkgIndex;
                pkgIndexPubkey = config.system.pkgIndexPubkey;
                autoUpgrade = {
                  enable = config.system.autoUpgrade.enable;
                  allowReboot = config.system.autoUpgrade.allowReboot;
                };
                activationScripts = config.system.activationScripts;
                activationContinueOnError = config.system.activationContinueOnError;
              };

              boot = {
                initrd = {
                  profile = config.boot.initrd.profile;
                  packages = normalizedInitrdPackages;
                };
                loader = {
                  partition = config.boot.loader.partition;
                  maxGenerations = config.boot.loader.maxGenerations;
                  firmware = config.boot.loader.firmware;
                };
                root = {
                  method = config.boot.root.method;
                  device = config.boot.root.device;
                  indexDevice = config.boot.root.indexDevice;
                  budgetMiB = config.boot.root.budgetMiB;
                };
                nvram = {
                  partition = config.boot.nvram.partition;
                  unlockPolicy = config.boot.nvram.unlockPolicy;
                };
                swap = {
                  partition = config.boot.swap.partition;
                  ramTierMiB = config.boot.swap.ramTierMiB;
                  encrypted = config.boot.swap.encrypted;
                };
                debug = {
                  smp = config.boot.debug.smp;
                  flags = config.boot.debug.flags;
                  console = config.boot.debug.console;
                  aeadLoopback = config.boot.debug.aeadLoopback;
                };
                disks = {
                  devices = config.boot.disks.devices;
                };
                preActivationCommands = config.boot.preActivationCommands;
                postBootCommands = config.boot.postBootCommands;
                kernelProfile = config.boot.kernelProfile;
                service = config.boot.service;
              };

              environment = {
                systemPackages = normalizedSystemPackages;
                sourceTrees = normalizedSourceTrees;
                variables = config.environment.variables;
                namespace = {
                  extraBinds = config.environment.namespace.extraBinds;
                };
              };

              networking = {
                sysname = config.networking.sysname;
                domain = config.networking.domain;
                requireNoLegacy = config.networking.requireNoLegacy;
                interfaces = config.networking.interfaces;
                nameservers = config.networking.nameservers;
                dhcp = {
                  enable = config.networking.dhcp.enable;
                };
                ipv6 = {
                  slaac = config.networking.ipv6.slaac;
                };
                ndb = {
                  extraLines = config.networking.ndb.extraLines;
                };
              };

              time = {
                timeZone = config.time.timeZone;
                ntp = {
                  enable = config.time.ntp.enable;
                  servers = config.time.ntp.servers;
                };
              };

              pkgIndex = config.system.pkgIndex;
              pkgIndexPubkey = config.system.pkgIndexPubkey;

              authority = authoritySpec;
              join = joinSpec;

              mesh = {
                authority = authoritySpec;
                join = joinSpec;
                discover = {
                  enable = config.mesh.discover.enable;
                  autoMountDom = config.mesh.discover.autoMountDom;
                  unhealthyAfterSec = config.mesh.discover.unhealthyAfterSec;
                  deadAfterSec = config.mesh.discover.deadAfterSec;
                  softUnionMounts = config.mesh.discover.softUnionMounts;
                  meshScale = config.mesh.discover.meshScale;
                };
                rbac = {
                  policySeq = config.mesh.rbac.policySeq;
                  groupCeiling = config.mesh.rbac.groupCeiling;
                  groupClaims = config.mesh.rbac.groupClaims;
                  quotaProfiles = config.mesh.rbac.quotaProfiles;
                  roles = config.mesh.rbac.roles;
                  scopes = config.mesh.rbac.scopes;
                  federation = config.mesh.rbac.federation;
                  principalOverrides = config.mesh.rbac.principalOverrides;
                };
              };

              security = {
                factotum = {
                  vaultPath = config.security.factotum.vaultPath;
                  autoReloadCrl = config.security.factotum.autoReloadCrl;
                  residentProfile = config.security.factotum.residentProfile;
                  supervise = config.security.factotum.supervise;
                };
                rbac = {
                  enable = config.security.rbac.enable;
                  policyPath = config.security.rbac.policyPath;
                  trustKeyPath = config.security.rbac.trustKeyPath;
                  membershipPath = config.security.rbac.membershipPath;
                };
              };

              programs = {
                git = {
                  enable = config.programs.git.enable;
                  geometricFactor = config.programs.git.geometricFactor;
                  packCacheMiB = config.programs.git.packCacheMiB;
                  allowFullRepack = config.programs.git.allowFullRepack;
                  defaultBranch = config.programs.git.defaultBranch;
                  userName = config.programs.git.userName;
                  userEmail = config.programs.git.userEmail;
                };
                toolchain = {
                  enable = config.programs.toolchain.enable;
                  rustcBackend = config.programs.toolchain.rustcBackend;
                  clangEnable = config.programs.toolchain.clangEnable;
                  apexSysroot = config.programs.toolchain.apexSysroot;
                  vendorDir = config.programs.toolchain.vendorDir;
                  pipeProcMacros = config.programs.toolchain.pipeProcMacros;
                };
                rc = config.programs.rc;
                starship = config.programs.starship;
                gfx05 = config.programs.gfx05;
              };

              users = {
                principals = config.users.principals;
                users = config.users.users;
              };

              services = {
                venti = {
                  enable = config.services.venti.enable;
                  listenAddr = config.services.venti.listenAddr;
                  arenas = config.services.venti.arenas;
                  index = config.services.venti.index;
                  bloomMiB = config.services.venti.bloomMiB;
                  compression = config.services.venti.compression;
                  budgetMiB = config.services.venti.budgetMiB;
                  gcInterval = config.services.venti.gcInterval;
                  trimEnable = config.services.venti.trimEnable;
                  beaconTags = config.services.venti.beacon.tags;
                  beacon = {
                    enable = config.services.venti.beacon.enable;
                    instance = config.services.venti.beacon.instance;
                    requiredGroups = config.services.venti.beacon.requiredGroups;
                    tags = config.services.venti.beacon.tags;
                  };
                };
                fossil = {
                  enable = config.services.fossil.enable;
                  partition = config.services.fossil.partition;
                  ventiTarget = config.services.fossil.ventiTarget;
                  snapshotInterval = config.services.fossil.snapshotInterval;
                  listenAddr = config.services.fossil.listenAddr;
                  indexPartition = config.services.fossil.indexPartition;
                  budgetMiB = config.services.fossil.budgetMiB;
                  rbacPolicy = config.services.fossil.rbacPolicy;
                  rbacKey = config.services.fossil.rbacKey;
                  ctlPath = config.services.fossil.ctlPath;
                  beacon = {
                    enable = config.services.fossil.beacon.enable;
                    instance = config.services.fossil.beacon.instance;
                    requiredGroups = config.services.fossil.beacon.requiredGroups;
                    tags = config.services.fossil.beacon.tags;
                  };
                };
                cpu = {
                  enable = config.services.cpu.enable;
                  exportRoot = config.services.cpu.exportRoot;
                  requiredGroups = config.services.cpu.requiredGroups;
                  migrationEnable = config.services.cpu.migration.enable;
                  migration = {
                    enable = config.services.cpu.migration.enable;
                    maxConcurrentIn = config.services.cpu.migration.maxConcurrentIn;
                    listenAddr = config.services.cpu.migration.listenAddr;
                    mode = config.services.cpu.migration.mode;
                    maxPreCopyRounds = config.services.cpu.migration.maxPreCopyRounds;
                    stopAndCopyThresholdPages = config.services.cpu.migration.stopAndCopyThresholdPages;
                    cutoverDeadlineMs = config.services.cpu.migration.cutoverDeadlineMs;
                    evacuateOnDrain = config.services.cpu.migration.evacuateOnDrain;
                  };
                };
                rexec = {
                  enable = config.services.rexec.enable;
                  listenAddr = config.services.rexec.listenAddr;
                  service = config.services.rexec.service;
                  dom = config.services.rexec.dom;
                  user = config.services.rexec.user;
                  uid = config.services.rexec.uid;
                  profile = config.services.rexec.profile;
                  rpc = config.services.rexec.rpc;
                  publication = config.services.rexec.publication;
                  receipt = config.services.rexec.receipt;
                  witness = config.services.rexec.witness;
                  nodeDigest = config.services.rexec.nodeDigest;
                  epochFloor = config.services.rexec.epochFloor;
                };
                gpu = {
                  enable = config.services.gpu.enable;
                  devices = config.services.gpu.devices;
                  headless = config.services.gpu.headless;
                  requiredGroups = config.services.gpu.requiredGroups;
                  inferDaemon = config.services.gpu.inferDaemon.enable;
                };
                desktop = {
                  enable = config.services.desktop.enable;
                  windowManager = config.services.desktop.windowManager;
                  vdbarEnable = config.services.desktop.vdbar.enable;
                  localWorkspaces = config.services.desktop.vdbar.localWorkspaces;
                  autoLaunch = config.services.desktop.autoLaunch;
                  exportRemoteRio = config.services.desktop.exportRemoteRio;
                  bar = {
                    enable = config.services.desktop.bar.enable;
                    position = config.services.desktop.bar.position;
                    separator = config.services.desktop.bar.separator;
                    width = config.services.desktop.bar.width;
                    dateFormat = config.services.desktop.bar.dateFormat;
                    showSysstat = config.services.desktop.bar.showSysstat;
                    showSwap = config.services.desktop.bar.showSwap;
                  };
                  plumber = {
                    enableR9Enroll = config.services.desktop.plumber.enableR9Enroll;
                    enable = config.services.desktop.plumber.enable;
                    rulesFiles = config.services.desktop.plumber.rulesFiles;
                    extraRules = config.services.desktop.plumber.extraRules;
                  };
                  fbcons = {
                    enable = config.services.desktop.fbcons.enable;
                    font = config.services.desktop.fbcons.font;
                  };
                  inherit (config.services.desktop) background effects input ornaments shell theme;
                } // lib.optionalAttrs (builtins.length config.services.desktop.startupWindows > 0) {
                  startupWindows = map
                    (w: {
                      command = w.command;
                      x = w.x;
                      y = w.y;
                      width = w.width;
                      height = w.height;
                      label = w.label;
                      workspace = w.workspace;
                    })
                    config.services.desktop.startupWindows;
                };
                audio = {
                  enable = config.services.audio.enable;
                  exportSink = config.services.audio.exportSink;
                  instance = config.services.audio.instance;
                  hwDelayMs = config.services.audio.hwDelayMs;
                  mux = {
                    enable = config.services.audio.mux.enable;
                    sampleRate = config.services.audio.mux.sampleRate;
                    channels = config.services.audio.mux.channels;
                    bufferMs = config.services.audio.mux.bufferMs;
                  };
                };
                r9sl = {
                  enable = config.services.r9sl.enable;
                  vcpus = config.services.r9sl.vcpus;
                  memoryMiB = config.services.r9sl.memoryMiB;
                  kernel = config.services.r9sl.kernel;
                  initramfs = config.services.r9sl.initramfs;
                  sharedMounts = config.services.r9sl.sharedMounts;
                  seamlessWayland = config.services.r9sl.seamlessWayland;
                };
                dmz = {
                  webEnable = config.services.dmz.web.enable;
                  enrollEnable = config.services.dmz.enroll.enable;
                  edgeEnable = config.services.dmz.edge.enable;
                };
                roads = {
                  enable = config.services.roads.enable;
                  listenAddr = config.services.roads.listenAddr;
                  issuerUrl = config.services.roads.issuerUrl;
                  storePath = config.services.roads.storePath;
                  crlPublishIntervalSec = config.services.roads.crlPublishIntervalSec;
                };
                enrollsrv = {
                  enable = config.services.enrollsrv.enable;
                  listenAddr = config.services.enrollsrv.listenAddr;
                  ticketStorePath = config.services.enrollsrv.ticketStorePath;
                  certTtlHours = config.services.enrollsrv.certTtlHours;
                };
                crlsync = {
                  enable = config.services.crlsync.enable;
                  pollIntervalSec = config.services.crlsync.pollIntervalSec;
                  keyFile = config.services.crlsync.keyFile;
                  sources = config.services.crlsync.sources;
                  targetPath = config.services.crlsync.targetPath;
                };
                webfs = {
                  enable = config.services.webfs.enable;
                  mountPoint = config.services.webfs.mountPoint;
                  srvName = config.services.webfs.srvName;
                  userAgent = config.services.webfs.userAgent;
                  timeoutMs = config.services.webfs.timeoutMs;
                  maxRedirects = config.services.webfs.maxRedirects;
                };
                upas = {
                  enable = config.services.upas.enable;
                  maildir = config.services.upas.maildir;
                  faceDict = config.services.upas.faceDict;
                  imap = {
                    enable = config.services.upas.imap.enable;
                    listenAddr = config.services.upas.imap.listenAddr;
                  };
                  smtp = {
                    enable = config.services.upas.smtp.enable;
                  };
                };
                chat = {
                  enable = config.services.chat.enable;
                  srvName = config.services.chat.srvName;
                };
                ccAgent = {
                  enable = config.services.ccAgent.enable;
                };
              };
            };
      };
    };
  };

  config = {
    _module.args.pkgs = r9pkgs.pkgs;

    system.assertions = packageAssertions ++ hookAssertions;
  };
}
