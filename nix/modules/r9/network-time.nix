# Networking and environment options and assertions.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

  r9pkgs = import ../../pkgs/r9pkgs.nix;

  roleSystemPackages =
    lib.optionals config.services.cpu.migration.enable [ "migd" "migctl" ]
    ++ lib.optionals config.services.venti.enable [ "ventisrv" ]
    ++ lib.optionals config.services.fossil.enable [ "fossilsrv" ]
    ++ lib.optionals config.services.desktop.enable r9pkgs.desktop_system_packages;

  roleSourceTrees =
    lib.optionals config.services.desktop.enable r9pkgs.desktop_source_trees;

  isValidSysname = s:
    let len = builtins.stringLength s;
    in len >= 1 && len <= 63 && (builtins.match "[a-z0-9-]+" s != null);

  ipv4CidrSubmodule = types.submodule {
    options = {
      address = mkOption {
        type = types.str;
        example = "10.20.0.2/24";
        description = "IPv4 CIDR address.";
      };
      gateway = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional default IPv4 gateway.";
      };
    };
  };

  interfaceSubmodule = types.submodule {
    options = {
      mac = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional hardware MAC pin binding /net/etherN.";
      };
      ipv4 = mkOption {
        type = types.either (types.enum [ "dhcp" "none" ]) ipv4CidrSubmodule;
        default = "dhcp";
        description = "IPv4 configuration mode or static CIDR block.";
      };
      ipv6LinkLocal = mkOption {
        type = types.bool;
        default = true;
        description = "Enable IPv6 link-local MeshBeaconV1 discovery.";
      };
      meshRole = mkOption {
        type = types.enum [ "internal" "storage" "display" "public-dmz" ];
        default = "internal";
        description = "VLAN security posture governing PSK requirement and beacon emission.";
      };
    };
  };

in
{
  options = {
    environment = {
      systemPackages = mkOption {
        type = types.listOf types.str;
        default = r9pkgs.base_system_packages ++ roleSystemPackages;
        description = "r9pkgs names realized in the Fossil generation sw/ tree.";
      };
      sourceTrees = mkOption {
        type = types.listOf types.str;
        default = roleSourceTrees;
        description = "r9pkgs source/asset bundles realized on Fossil.";
      };
    };

    networking = {
      sysname = mkOption {
        type = types.str;
        description = "Plan 9 /dev/sysname node identifier (1..63 chars of [a-z0-9-]).";
      };

      domain = mkOption {
        type = types.str;
        example = "acme.r9";
        description = "Cryptographic mesh authority domain.";
      };

      interfaces = mkOption {
        type = types.attrsOf interfaceSubmodule;
        default = { };
        description = "Per-NIC /net/etherN bindings and mesh role posture.";
      };

      requireNoLegacy = mkOption {
        type = types.bool;
        default = true;
        description = "Enforce rfork(RFNOLEGACY) across system daemons.";
      };
    };
  };

  config.system.assertions = [
    {
      code = "E_INVALID_SYSNAME";
      assertion = isValidSysname config.networking.sysname;
      message = "networking.sysname '${config.networking.sysname}' must be 1..=63 chars of [a-z0-9-]";
    }
  ];
}
