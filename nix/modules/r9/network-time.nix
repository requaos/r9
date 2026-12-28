# Networking and environment options and assertions.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

  r9pkgs = import ../../pkgs/r9pkgs.nix;

  roleSystemPackages = r9pkgs.role_system_packages {
    cpuEnable = config.services.cpu.enable;
    rexecEnable = config.services.rexec.enable;
    cpuMigrationEnable = config.services.cpu.migration.enable;
    gpuInferEnable = config.services.gpu.enable && config.services.gpu.inferDaemon.enable;
    ventiEnable = config.services.venti.enable;
    fossilEnable = config.services.fossil.enable;
    desktopEnable = config.services.desktop.enable;
    desktopPlumberEnable = config.services.desktop.plumber.enable;
    roadsEnable = config.services.roads.enable;
    enrollsrvEnable = config.services.enrollsrv.enable;
    crlsyncEnable = config.services.crlsync.enable;
    webfsEnable = config.services.webfs.enable;
    upasEnable = config.services.upas.enable;
    desktopBarEnable = config.services.desktop.bar.enable;
    desktopFbconsEnable = config.services.desktop.fbcons.enable;
    audioMuxEnable = config.services.audio.mux.enable;
    chatEnable = config.services.chat.enable;
    r9slEnable = config.services.r9sl.enable;
    ccAgentAlways = config.services.ccAgent.enable == "always";
    autoUpgradeEnable = config.system.autoUpgrade.enable;
    gitEnable = config.programs.git.enable;
    starshipEnable = config.programs.starship.enable;
    gfx05Enable = config.programs.gfx05.enable;
    userPackages = lib.concatMap (user: user.packages) (builtins.attrValues config.users.users);
  };

  roleSourceTrees = r9pkgs.role_source_trees {
    desktopEnable = config.services.desktop.enable;
    ttfFont = config.services.desktop.shell.font.source == "ttf";
    starshipEnable = config.programs.starship.enable;
  };

  isValidSysname = s:
    let len = builtins.stringLength s;
    in len >= 1 && len <= 63 && (builtins.match "[a-z0-9-]+" s != null);

  isControlFree = value:
    lib.all (char: builtins.match "[[:cntrl:]]" char == null)
      (lib.stringToCharacters value);

  isValidTimeZone = timeZone:
    timeZone != ""
    && !(lib.hasInfix ".." timeZone)
    && isControlFree timeZone;

  isValidEnvVarName = name:
    name != ""
    && !(lib.hasInfix "/" name)
    && isControlFree name;

  ipv4CidrSubmodule = types.submodule {
    options = {
      address = mkOption {
        type = types.str;
        example = "10.20.0.2/24";
        description = "IPv4 CIDR address; space- or comma-separated CIDRs configure multiple addresses on one interface.";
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
        description = "Enable IPv6 link-local MeshBeacon discovery.";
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
      variables = mkOption {
        type = types.attrsOf types.str;
        default = { };
        description = "Global #e key/value environment pairs.";
      };
      namespace = {
        extraBinds = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Declarative /lib/namespace bind/mount lines.";
        };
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

      nameservers = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Recursive DNS resolver addresses.";
      };

      dhcp = {
        enable = mkOption {
          type = types.bool;
          default = false;
          description = "Enable DHCP client configuration.";
        };
      };

      ipv6 = {
        slaac = mkOption {
          type = types.bool;
          default = true;
          description = "Enable IPv6 stateless address autoconfiguration.";
        };
      };

      ndb = {
        extraLines = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Additional /lib/ndb/local lines.";
        };
      };
    };

    time = {
      timeZone = mkOption {
        type = types.str;
        default = "UTC";
        description = "System timezone name (no '..' or control bytes).";
      };
      ntp = {
        enable = mkOption {
          type = types.bool;
          default = true;
          description = "Enable NTP time synchronization.";
        };
        servers = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "NTP server addresses.";
        };
      };
    };
  };

  config.system.assertions = [
    {
      code = "E_INVALID_SYSNAME";
      assertion = isValidSysname config.networking.sysname;
      message = "networking.sysname '${config.networking.sysname}' must be 1..=63 chars of [a-z0-9-]";
    }
    {
      code = "E_INVALID_TIMEZONE";
      assertion = isValidTimeZone config.time.timeZone;
      message = "time.timeZone '${config.time.timeZone}' must be non-empty without '..' or control bytes";
    }
    {
      code = "E_ENV_VAR_NAME";
      assertion =
        builtins.all isValidEnvVarName (builtins.attrNames config.environment.variables);
      message = "environment.variables keys must be non-empty without '/' or NUL";
    }
    {
      code = "E_NAMESPACE_LINE";
      assertion =
        builtins.all isControlFree config.environment.namespace.extraBinds;
      message = "environment.namespace.extraBinds entries must not contain control characters or newlines";
    }
  ];
}
