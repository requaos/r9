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
        description = "Broadcast signed MeshBeaconV1 heartbeats for this service.";
      };
      instance = mkOption {
        type = types.str;
        default = defaultInstance;
        description = "Service instance identifier (res_class:res_instance).";
      };
      requiredGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group names required in client MeshCert.groups.";
      };
      tags = mkOption {
        type = types.listOf types.str;
        default = defaultTags;
        description = "Capability tags advertised in MeshBeaconV1.";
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

      swap.partition = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional swap block partition bound to ds/ portable page-out.";
      };

      disks.devices = mkOption {
        type = types.attrsOf (types.attrsOf diskPartitionSubmodule);
        default = { };
        description = "Declarative 8 KiB-aligned disk partition geometry.";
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
  ];
}
