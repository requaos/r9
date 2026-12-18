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

  normalizePackages = xs: lib.sort (a: b: a < b) (lib.unique xs);

  roleSystemPackages =
    lib.optionals config.services.cpu.migration.enable [ "migd" "migctl" ]
    ++ lib.optionals config.services.venti.enable [ "ventisrv" ]
    ++ lib.optionals config.services.fossil.enable [ "fossilsrv" ]
    ++ lib.optionals config.services.desktop.enable r9pkgs.desktop_system_packages;

  roleInitrdPackages =
    lib.optionals config.services.fossil.enable [ "fossilsrv" ];

  roleSourceTrees =
    lib.optionals config.services.desktop.enable r9pkgs.desktop_source_trees;

  normalizedInitrdPackages =
    normalizePackages (config.boot.initrd.packages ++ roleInitrdPackages);
  normalizedSystemPackages =
    normalizePackages (config.environment.systemPackages ++ roleSystemPackages);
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

in
{
  imports = [
    ./r9/boot-storage.nix
    ./r9/network-time.nix
    ./r9/security-mesh.nix
    ./r9/desktop-apps.nix
    ./r9/programs-users.nix
  ];

  options = {
    system = {
      stateVersion = mkOption {
        type = types.str;
        example = "2026.12";
        description = "Stateful on-disk layout version pin (r9nvram, Venti, Fossil).";
      };

      arch = mkOption {
        type = types.enum [ "x86_64" "amd64" "aarch64" "arm64" ];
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

      autoUpgrade = {
        enable = mkEnableOption "QTLEASED centralized fleet pull watcher";
        allowReboot = mkOption {
          type = types.bool;
          default = false;
          description = "Allow automatic reboot when boot.kernelParams change.";
        };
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

              boot.initrd = {
                profile = config.boot.initrd.profile;
                packages = normalizedInitrdPackages;
              };

              environment = {
                systemPackages = normalizedSystemPackages;
                sourceTrees = normalizedSourceTrees;
              };

              pkgIndex = config.system.pkgIndex;

              authority = {
                enable = config.mesh.authority.enable;
                mode = config.mesh.authority.mode;
                rootCaPub = config.mesh.authority.rootCaPub;
                activeSigningKid = config.mesh.authority.activeSigningKid;
                clusterPskRef = config.mesh.authority.clusterPskRef;
                fleetNodesDir = config.mesh.authority.fleetNodesDir;
                groups = config.mesh.authority.groups;
                attenuatedGroups = config.mesh.authority.attenuatedGroups;
              };

              join = {
                enable = config.mesh.join.enable;
                authorityEndpoints = config.mesh.join.authorityEndpoints;
                rootCaPub = config.mesh.join.rootCaPub;
                enrollmentMethod = config.mesh.join.enrollmentMethod;
                tokenFile = config.mesh.join.tokenFile;
                bundleFile = config.mesh.join.bundleFile;
                requestedGroups = config.mesh.join.requestedGroups;
              };

              services = {
                venti = {
                  enable = config.services.venti.enable;
                  listenAddr = config.services.venti.listenAddr;
                  arenas = config.services.venti.arenas;
                  index = config.services.venti.index;
                  compression = config.services.venti.compression;
                  beaconTags = config.services.venti.beacon.tags;
                };
                fossil = {
                  enable = config.services.fossil.enable;
                  partition = config.services.fossil.partition;
                  ventiTarget = config.services.fossil.ventiTarget;
                  snapshotInterval = config.services.fossil.snapshotInterval;
                  listenAddr = config.services.fossil.listenAddr;
                };
                cpu = {
                  enable = config.services.cpu.enable;
                  exportRoot = config.services.cpu.exportRoot;
                  requiredGroups = config.services.cpu.requiredGroups;
                  migrationEnable = config.services.cpu.migration.enable;
                };
                gpu = {
                  enable = config.services.gpu.enable;
                  headless = config.services.gpu.headless;
                  requiredGroups = config.services.gpu.requiredGroups;
                  inferDaemon = config.services.gpu.inferDaemon.enable;
                };
                desktop = {
                  enable = config.services.desktop.enable;
                  vdbarEnable = config.services.desktop.vdbar.enable;
                  localWorkspaces = config.services.desktop.vdbar.localWorkspaces;
                  autoLaunch = config.services.desktop.autoLaunch;
                  exportRemoteRio = config.services.desktop.exportRemoteRio;
                  inherit (config.services.desktop) background effects input shell theme;
                };
                audio = {
                  enable = config.services.audio.enable;
                  exportSink = config.services.audio.exportSink;
                  instance = config.services.audio.instance;
                };
                r9sl = {
                  enable = config.services.r9sl.enable;
                  vcpus = config.services.r9sl.vcpus;
                  memoryMiB = config.services.r9sl.memoryMiB;
                  seamlessWayland = config.services.r9sl.seamlessWayland;
                };
                dmz = {
                  webEnable = config.services.dmz.web.enable;
                  enrollEnable = config.services.dmz.enroll.enable;
                  edgeEnable = config.services.dmz.edge.enable;
                };
              };
            };
      };
    };
  };

  config = {
    _module.args.pkgs = r9pkgs.pkgs;

    system.assertions = packageAssertions;
  };
}
