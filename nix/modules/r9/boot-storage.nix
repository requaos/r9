# Boot, initrd, disk geometry, Venti and Fossil options and assertions.
{ config, lib, ... }:

let
  inherit (lib)
    mkEnableOption
    mkOption
    types
    ;

  r9pkgs = import ../../pkgs/r9pkgs.nix;

  defaultUnlockPolicy =
    if config.mesh.authority.enable && config.mesh.authority.mode == "company-seed"
    then "dual-operator"
    else if config.mesh.join.enable
    then "platform-seed"
    else "passphrase";

  defaultVentiTarget =
    if config.services.venti.enable then "local" else "discover";

  defaultBootRootMethod =
    if config.services.fossil.enable && config.services.fossil.partition != null
    then "fossil"
    else "paqfs";

  defaultLoaderFirmware =
    if config.system.arch == "aarch64" || config.system.arch == "arm64" then "virt"
    else if config.system.arch == "riscv64" then "opensbi"
    else "uefi";

  defaultKernelProfile =
    if config.system.arch == "aarch64" || config.system.arch == "arm64" then "virt"
    else if config.system.arch == "riscv64" then "orangepi_rv2"
    else "q35";

  isAbsolutePath = path: lib.hasPrefix "/" path;

  diskPartitionSubmodule = types.submodule {
    options = {
      startByte = mkOption {
        type = types.ints.unsigned;
        description = "8 KiB-aligned partition start offset in bytes.";
      };
      sizeBytes = mkOption {
        type = types.ints.unsigned;
        description = "8 KiB-aligned partition size in bytes.";
      };
    };
  };

  beaconSubmodule = defaultInstance: defaultTags: types.submodule {
    options = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Broadcast signed MeshBeacon heartbeats for this service.";
      };
      instance = mkOption {
        type = types.str;
        default = defaultInstance;
        description = "Service instance identifier (res_class:res_instance).";
      };
      requiredGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Group directory labels or canonical decimal GIDs required for admission.";
      };
      tags = mkOption {
        type = types.listOf types.str;
        default = defaultTags;
        description = "Capability tags advertised in MeshBeacon.";
      };
    };
  };

in
{
  options = {
    boot = {
      initrd = {
        profile = mkOption {
          type = types.enum [ "local" "net" "install" ];
          default = "local";
          description = "Initrd package profile; selects the default boot.initrd.packages set.";
        };
        packages = mkOption {
          type = types.listOf types.str;
          default = r9pkgs.profile_packages config.boot.initrd.profile;
          description = "r9pkgs names staged into the initial ramdisk (initrd allowlist validated).";
        };
      };

      loader = {
        partition = mkOption {
          type = types.str;
          default = "/dev/sdC0/9fat";
          description = "Bootloader and plan9.ini rollback menu partition.";
        };
        maxGenerations = mkOption {
          type = types.ints.positive;
          default = 10;
          description = "Maximum [genNNNN] stanzas retained in plan9.ini.";
        };
        firmware = mkOption {
          type = types.enum [ "bios" "uefi" "virt" "opensbi" ];
          default = defaultLoaderFirmware;
          description = "Boot firmware target (BIOS, OVMF UEFI on x86_64, virt on aarch64, or OpenSBI on riscv64).";
        };
      };

      root = {
        method = mkOption {
          type = types.enum [ "fossil" "paqfs" "net" ];
          default = defaultBootRootMethod;
          description = "Root filesystem boot method (fossil!#S/..., paqfs initrd, or net).";
        };
        device = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "#S/sdF0/data";
          description = "Fossil root device for boot(8) fossil!<dev>[!<isect>].";
        };
        indexDevice = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "#S/sdF1/data";
          description = "Optional disk-backed Venti index (R9VIDX01 isect) device for STOR-10.";
        };
        budgetMiB = mkOption {
          type = types.ints.positive;
          default = 64;
          description = "Fossil cache budget in MiB (mapped to #e/fossilbudget).";
        };
      };

      kernelParams = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Extra plan9.ini arguments (each <= 96 bytes).";
      };

      nvram = {
        partition = mkOption {
          type = types.str;
          default = "/dev/sdC0/r9nvram";
          description = "Path to the dual-slot ChaCha20-BLAKE3 r9nvram partition or \"ram-ephemeral\".";
        };
        unlockPolicy = mkOption {
          type = types.enum [ "passphrase" "platform-seed" "ephemeral" "dual-operator" ];
          default = defaultUnlockPolicy;
          description = "Key unsealing policy into /mnt/factotum/ctl at early boot.";
        };
      };

      swap = {
        partition = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional swap block partition bound to ds/ portable page-out.";
        };
        ramTierMiB = mkOption {
          type = types.ints.unsigned;
          default = 64;
          description = "Tier-1 RAM swap tier size in MiB.";
        };
        encrypted = mkOption {
          type = types.bool;
          default = true;
          description = "Require authenticated Tier-2 swap encryption.";
        };
      };

      debug = {
        smp = mkOption {
          type = types.ints.positive;
          default = 2;
          description = "SMP processor count (1..=64).";
        };
        flags = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Debug kernel boot flags (e.g. proc, net).";
        };
        console = mkOption {
          type = types.enum [ "uart" "fbcons" "both" ];
          default = "uart";
          description = "Debug console output target.";
        };
        aeadLoopback = mkOption {
          type = types.bool;
          default = false;
          description = "Enable authenticated AEAD loopback diagnostics.";
        };
      };

      disks.devices = mkOption {
        type = types.attrsOf (types.attrsOf diskPartitionSubmodule);
        default = { };
        description = "Declarative 8 KiB-aligned disk partition geometry.";
      };

      preActivationCommands = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "rc lines run once the root is mounted and the generation is known, before anything else the activation does.";
      };

      postBootCommands = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "rc lines run after the generation's units have started.";
      };

      kernelProfile = mkOption {
        type = types.str;
        default = defaultKernelProfile;
        description = "The kernel profile the host builds for this node (an xtask kernel config name).";
      };

      service = mkOption {
        type = types.enum [ "terminal" "cpu" ];
        default = "terminal";
        description = "What init(8) boots the node as: termrc or cpurc.";
      };
    };

    services = {
      venti = {
        enable = mkEnableOption "Venti immutable BLAKE3 + Zstd CAS arena server";
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!17034";
        };
        arenas = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "8 KiB-aligned raw arena block partitions.";
        };
        index = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "8 KiB-aligned index section (isect) partitions.";
        };
        bloomMiB = mkOption {
          type = types.ints.positive;
          default = 256;
        };
        compression = mkOption {
          type = types.enum [ "zstd:1" "zstd:3" "zstd:9" "none" ];
          default = "zstd:3";
        };
        budgetMiB = mkOption {
          type = types.ints.positive;
          default = 64;
          description = "Venti cache/hot-index budget in MiB (>= 36 floor).";
        };
        gcInterval = mkOption {
          type = types.str;
          default = "24h";
          description = "Venti garbage-collection interval.";
        };
        trimEnable = mkOption {
          type = types.bool;
          default = true;
          description = "Enable arena trim marking.";
        };
        beacon = mkOption {
          type = beaconSubmodule "main" [ "blake3" "zstd" ];
          default = { };
        };
      };

      fossil = {
        enable = mkEnableOption "Snapshot Fossil mutable filesystem & QTLEASED lease coordinator";
        partition = mkOption {
          type = types.nullOr types.str;
          default = null;
        };
        ventiTarget = mkOption {
          type = types.str;
          default = defaultVentiTarget;
          description = "\"local\", \"discover\", \"none\", or an explicit Venti dial string.";
        };
        snapshotInterval = mkOption {
          type = types.str;
          default = "15m";
        };
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!564";
        };
        indexPartition = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional disk-backed Venti index (isect) partition for --index.";
        };
        budgetMiB = mkOption {
          type = types.ints.positive;
          default = 64;
          description = "Fossil cache budget in MiB (>= 36 floor).";
        };
        rbacPolicy = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional absolute path to RBAC policy file.";
        };
        rbacKey = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional absolute path to RBAC signing key file.";
        };
        ctlPath = mkOption {
          type = types.str;
          default = "/adm/ctl";
          description = "Absolute path to the Fossil admin control channel.";
        };
        beacon = mkOption {
          type = beaconSubmodule "main" [ "qtleased" "bulkpage" ];
          default = { };
        };
      };
    };
  };

  config.system.assertions = [
    {
      code = "E_VENTI_MISSING_PARTITIONS";
      assertion =
        !config.services.venti.enable
        || (config.services.venti.arenas != [ ] && config.services.venti.index != [ ]);
      message = "services.venti.enable requires non-empty arenas and index lists";
    }
    {
      code = "E_FOSSIL_MISSING_PARTITION";
      assertion =
        !config.services.fossil.enable || (config.services.fossil.partition != null);
      message = "services.fossil.enable requires services.fossil.partition";
    }
    {
      code = "E_FOSSIL_MISSING_LOCAL_VENTI";
      assertion =
        !(config.services.fossil.enable && config.services.fossil.ventiTarget == "local")
        || config.services.venti.enable;
      message = "services.fossil.ventiTarget == \"local\" requires services.venti.enable = true";
    }
    {
      code = "E_ARGV_LIMIT_128B";
      assertion = builtins.all (kp: builtins.stringLength kp <= 96) config.boot.kernelParams;
      message = "boot.kernelParams entry exceeds 96-byte safe Plan r9 exec argv ceiling";
    }
    {
      code = "E_BOOT_ROOT_DEVICE_REQUIRED";
      assertion =
        config.boot.root.method != "fossil"
        || config.boot.root.device != null
        || config.services.fossil.partition != null;
      message = "boot.root.method == \"fossil\" requires boot.root.device or services.fossil.partition";
    }
    {
      code = "E_BOOT_SMP_RANGE";
      assertion = config.boot.debug.smp >= 1 && config.boot.debug.smp <= 64;
      message = "boot.debug.smp must be in 1..=64";
    }
    {
      code = "E_VENTI_BUDGET_MIN";
      assertion = config.services.venti.budgetMiB >= 36;
      message = "services.venti.budgetMiB must be >= 36";
    }
    {
      code = "E_FOSSIL_BUDGET_MIN";
      assertion = config.services.fossil.budgetMiB >= 36;
      message = "services.fossil.budgetMiB must be >= 36";
    }
    {
      code = "E_FOSSIL_RBAC_KEY_REQUIRED";
      assertion =
        isAbsolutePath config.services.fossil.ctlPath
        && (
          config.services.fossil.rbacPolicy == null
          || (
            isAbsolutePath config.services.fossil.rbacPolicy
            && config.services.fossil.rbacKey != null
            && isAbsolutePath config.services.fossil.rbacKey
          )
        )
        && (
          config.services.fossil.rbacKey == null
          || isAbsolutePath config.services.fossil.rbacKey
        );
      message = "services.fossil RBAC paths (rbacPolicy, rbacKey, ctlPath) must be absolute and rbacPolicy requires rbacKey";
    }
  ];
}
