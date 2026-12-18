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

  isHexString = len: s:
    (builtins.stringLength s == len)
    && (builtins.match "[0-9a-fA-F]{${toString len}}" s != null);

  isValidSysname = s:
    let len = builtins.stringLength s;
    in len >= 1 && len <= 63 && (builtins.match "[a-z0-9-]+" s != null);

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

  principalSubmodule = { name, ... }: {
    options = {
      uid = mkOption {
        type = types.ints.u32;
        description = "Dense 32-bit principal_uid indexed by revoked.roar CRLs.";
      };
      groups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group memberships from mesh.authority.groups.";
      };
      home = mkOption {
        type = types.str;
        default = "/usr/${name}";
        description = "Home directory created on Snapshot Fossil.";
      };
    };
  };

  defaultGroups = {
    wheel = 0;
    compute = 1;
    storage = 2;
    gpu = 3;
    members = 4;
  };

  defaultSigningKid =
    if config.mesh.authority.mode == "company-seed" then 2 else 1;

  defaultUnlockPolicy =
    if config.mesh.authority.enable && config.mesh.authority.mode == "company-seed"
    then "dual-operator"
    else if config.mesh.join.enable
    then "platform-seed"
    else "passphrase";

  defaultVentiTarget =
    if config.services.venti.enable then "local" else "discover";

  normalizedArch =
    if config.system.arch == "amd64" then "x86_64"
    else if config.system.arch == "arm64" then "aarch64"
    else config.system.arch;

  desktopColorRoles = [
    "desktop" "windowBg" "windowBgUnfocused" "windowFg" "cursor" "focusBorder" "idleBorder"
    "scrollBg" "scrollThumb" "scrollRule" "menuBg" "menuBorder" "menuHover" "menuText"
    "menuHoverText" "sweep" "selectionBg" "selectionFg" "pointerFill" "pointerOutline"
    "titleBg" "titleFocused" "titleIdle" "gpuPlaceholder" "vdbarBg" "vdbarActive" "vdbarTab"
    "vdbarText" "vdbarBadge"
  ];

  # Order-preserving subsets, so every generated spelling is canonical.
  subsets = xs:
    if xs == [ ] then [ [ ] ]
    else
      let rest = subsets (builtins.tail xs);
      in map (s: [ (builtins.head xs) ] ++ s) rest ++ rest;
  nonEmptySubsets = xs: builtins.filter (s: s != [ ]) (subsets xs);
  joinPlus = lib.concatStringsSep "+";

  desktopTriggers = lib.concatMap
    (mods: map (buttons: joinPlus (mods ++ buttons)) (nonEmptySubsets [ "left" "middle" "right" ]))
    (subsets [ "ctrl" "alt" "shift" "meta" ]);
  desktopTargets = map joinPlus (nonEmptySubsets [ "button1" "button2" "button3" ])
    ++ [ "middle" "exec" "plumb" "cut" "snarf" "paste" ];

  bindingParts = s: builtins.match "([^=]*)=(.*)" s;
  isDesktopBinding = s:
    let parts = bindingParts s;
    in parts != null
      && builtins.elem (builtins.elemAt parts 0) desktopTriggers
      && builtins.elem (builtins.elemAt parts 1) desktopTargets;
  bindingTrigger = s: builtins.elemAt (bindingParts s) 0;

  isDesktopColor = s: builtins.match "#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})" s != null;
  isNullOrColor = s: s == null || isDesktopColor s;

  controlChars = map
    (n: builtins.fromJSON "\"\\u${lib.fixedWidthString 4 "0" (lib.toHexString n)}\"")
    (lib.range 1 31 ++ [ 127 ]);
  isGuestPath = s:
    let len = builtins.stringLength s;
    in len >= 2 && len <= 1024 && lib.hasPrefix "/" s
      && !(builtins.any (c: builtins.elem c controlChars) (lib.stringToCharacters s))
      && builtins.all (c: c != "" && c != "." && c != "..")
        (lib.splitString "/" (builtins.substring 1 len s));

  inRange = lo: hi: v: v >= lo && v <= hi;

  desktopChecks =
    let
      d = config.services.desktop;
      shadow = d.effects.dropShadow;
      font = d.shell.font;
      bindings = d.input.mouse.bindings;
      step = d.input.scroll.linesPerStep;
      check = code: path: ok: message: { inherit code path ok message; };
    in
    [
      (check "E_DESKTOP_PATH" "background.image"
        (d.background.image == null || isGuestPath d.background.image)
        "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_DESKTOP_FIT" "background.fit"
        (builtins.elem d.background.fit [ "cover" "fill" "contain" "fit" "stretch" "center" "tile" ])
        "must be one of cover, fill, contain, fit, stretch, center, tile")
      (check "E_DESKTOP_COLOR" "background.color" (isNullOrColor d.background.color)
        "must be '#' followed by 6 or 8 hex digits")
      (check "E_DESKTOP_PRESET" "theme.preset"
        (builtins.elem d.theme.preset [ "plan9-classic" "dark" "light" ])
        "must be one of plan9-classic, dark, light")
    ]
    ++ map
      (role: check "E_DESKTOP_COLOR" "theme.colors.${role}" (isNullOrColor d.theme.colors.${role})
        "must be '#' followed by 6 or 8 hex digits")
      desktopColorRoles
    ++ [
      (check "E_DESKTOP_BORDER" "theme.borderWidth" (inRange 0 16 d.theme.borderWidth) "must be 0..16")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.offsetX" (inRange (-128) 128 shadow.offsetX) "must be -128..128")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.offsetY" (inRange (-128) 128 shadow.offsetY) "must be -128..128")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.radius" (inRange 0 64 shadow.radius) "must be 0..64")
      (check "E_DESKTOP_SHADOW" "effects.dropShadow.spread" (inRange 0 32 shadow.spread) "must be 0..32")
      (check "E_DESKTOP_COLOR" "effects.dropShadow.color" (isDesktopColor shadow.color)
        "must be '#' followed by 6 or 8 hex digits")
      (check "E_DESKTOP_OPACITY" "effects.dropShadow.opacity" (inRange 0 100 shadow.opacity) "must be 0..100")
      (check "E_DESKTOP_OPACITY" "effects.windowOpacity.focused"
        (inRange 0 100 d.effects.windowOpacity.focused) "must be 0..100")
      (check "E_DESKTOP_OPACITY" "effects.windowOpacity.unfocused"
        (inRange 0 100 d.effects.windowOpacity.unfocused) "must be 0..100")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.source" (builtins.elem font.source [ "builtin" "plan9" ])
        "must be builtin or plan9")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.family" (font.family == "mono") "must be mono")
      (check "E_DESKTOP_PATH" "shell.font.path" (font.path == null || isGuestPath font.path)
        "must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.path" (font.source != "builtin" || font.path == null)
        "must be null for the builtin source")
      (check "E_DESKTOP_FONT_SOURCE" "shell.font.path" (font.source != "plan9" || font.path != null)
        "is required for the plan9 source")
      (check "E_DESKTOP_PATH" "shell.font.path" (font.source != "plan9" || lib.hasSuffix ".font" font.path)
        "must name a .font file for the plan9 source")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.scale" (inRange 1 6 font.scale) "must be 1..6")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.size" (font.size == 0 || inRange 6 96 font.size)
        "must be 0 or 6..96")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.lineSpacing" (inRange 0 32 font.lineSpacing) "must be 0..32")
      (check "E_DESKTOP_FONT_METRICS" "shell.font.padding" (inRange 0 32 font.padding) "must be 0..32")
      (check "E_DESKTOP_FONT_WEIGHT" "shell.font.weight" (builtins.elem font.weight [ "normal" "bold" ])
        "must be normal or bold")
    ]
    ++ lib.imap0
      (i: b: check "E_DESKTOP_BINDING" "input.mouse.bindings[${toString i}]" (isDesktopBinding b)
        "must be a canonical trigger=target binding")
      bindings
    ++ lib.imap0
      (i: b: check "E_DESKTOP_BINDING_CONFLICT" "input.mouse.bindings[${toString i}]"
        (!builtins.elem (bindingTrigger b) (map bindingTrigger (lib.take i bindings)))
        "duplicates or conflicts with an earlier trigger")
      bindings
    ++ [
      (check "E_DESKTOP_BINDING" "input.mouse.bindings" (builtins.length bindings <= 112)
        "must hold at most 112 bindings")
      (check "E_DESKTOP_CHORD_TIMING" "input.mouse.chordWindowMs" (inRange 0 250 d.input.mouse.chordWindowMs)
        "must be 0..250")
      (check "E_DESKTOP_CHORD_TIMING" "input.mouse.chordSlopPx" (inRange 0 32 d.input.mouse.chordSlopPx)
        "must be 0..32")
      (check "E_DESKTOP_SCROLL" "input.scroll.linesPerStep"
        (if builtins.isInt step then step >= 1 else step == "page")
        "must be a positive integer or \"page\"")
    ];

  # findFirst stops forcing checks at the first failure, so later checks may
  # assume earlier ones held and exactly one desktop assertion can be false.
  desktopFirstFailure = lib.lists.findFirstIndex (c: !c.ok) null desktopChecks;

  desktopAssertions = lib.imap0
    (i: c: {
      inherit (c) code;
      assertion = desktopFirstFailure != i;
      message = "services.desktop.${c.path} ${c.message}";
    })
    desktopChecks;

  intOption = default: mkOption { type = types.int; inherit default; };
  strOption = default: mkOption { type = types.str; inherit default; };
  boolOption = default: mkOption { type = types.bool; inherit default; };
  nullOrStrOption = mkOption { type = types.nullOr types.str; default = null; };

in
{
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

    mesh = {
      authority = {
        enable = mkEnableOption "Domain Authority role";
        mode = mkOption {
          type = types.enum [ "company-seed" "standalone" "subordinate-enroll" ];
          default = "standalone";
          description = "Cryptographic authority profile.";
        };
        rootCaPub = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "64-hex-char Ed25519 public key pin of Master Root CA (kid=1).";
        };
        activeSigningKid = mkOption {
          type = types.ints.u32;
          default = defaultSigningKid;
          description = "Active signing kid loaded into factotum.";
        };
        clusterPskRef = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "URI (nvram://...) or absolute path to the cluster PSK, never an inline key.";
        };
        crlValidityHours = mkOption {
          type = types.ints.positive;
          default = 168;
          description = "Automatic revoked.roar crl_seq refresh cadence in hours.";
        };
        fleetNodesDir = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Directory exported at /n/dom/<domain>/nodes/.";
        };
        groups = mkOption {
          type = types.attrsOf (types.ints.between 0 63);
          default = defaultGroups;
          description = "Symbolic group name -> bit index (0..63) in MeshCert.groups.";
        };
        attenuatedGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Permitted group ceiling for subordinate-enroll DMZ authorities.";
        };
      };

      join = {
        enable = mkEnableOption "Enroll this node into an existing mesh Domain Authority";
        authorityEndpoints = mkOption {
          type = types.listOf types.str;
          default = [ "ff02::9:9!9999" "239.9.9.9!9999" ];
          description = "Unicast ip:port or multicast discovery endpoints.";
        };
        rootCaPub = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "64-hex-char Ed25519 kid=1 public key pin of target domain.";
        };
        enrollmentMethod = mkOption {
          type = types.enum [ "interactive-sas" "token-file" "offline-bundle" ];
          default = "interactive-sas";
          description = "Bootstrap trust exchange transport.";
        };
        tokenFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Ephemeral single-use HMAC join token file path.";
        };
        bundleFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Offline .r9join credential bundle path.";
        };
        requestedGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Symbolic groups requested in this node's CSR.";
        };
      };

      discover = {
        enable = mkOption {
          type = types.bool;
          default = true;
          description = "Run cmd/discover to maintain /srv and /n/dom mounts.";
        };
        autoMountDom = mkOption {
          type = types.bool;
          default = true;
          description = "Keep /n/dom/<domain> mounted for live revoked.roar updates.";
        };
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

      cpu = {
        enable = mkEnableOption "Compute worker (9P2000.aead exportfs + live process migration)";
        exportRoot = mkOption {
          type = types.str;
          default = "/";
        };
        requiredGroups = mkOption {
          type = types.listOf types.str;
          default = [ "compute" ];
        };
        migration = {
          enable = mkOption {
            type = types.bool;
            default = true;
            description = "Run sys/src/cmd/migd/ (cpu:mig) for ADR-008 workload mobility.";
          };
          maxConcurrentIn = mkOption {
            type = types.ints.positive;
            default = 4;
          };
        };
      };

      gpu = {
        enable = mkEnableOption "#G VirtIO-GPU Venus compute & remote rendering export";
        devices = mkOption {
          type = types.listOf types.ints.unsigned;
          default = [ 0 ];
        };
        headless = mkOption {
          type = types.bool;
          default = !config.services.desktop.enable;
          description = "Defaults to !config.services.desktop.enable.";
        };
        requiredGroups = mkOption {
          type = types.listOf types.str;
          default = [ "gpu" ];
        };
        inferDaemon.enable = mkEnableOption "r9-infer distributed transformer pipeline worker";
      };

      desktop = {
        enable = mkEnableOption "Interactive graphical terminal (rio r9-gpui compositor + vdbar + acme)";
        windowManager = mkOption {
          type = types.enum [ "rio-gpui" ];
          default = "rio-gpui";
        };
        vdbar = {
          enable = mkOption {
            type = types.bool;
            default = true;
          };
          localWorkspaces = mkOption {
            type = types.ints.positive;
            default = 4;
          };
        };
        autoLaunch = mkOption {
          type = types.listOf types.str;
          default = [ "acme" ];
        };
        exportRemoteRio = mkEnableOption "Export desktop over 9P2000.aead RRF1/RRI1";
        plumber.enableR9Enroll = mkOption {
          type = types.bool;
          default = true;
        };

        background = {
          image = nullOrStrOption;
          fit = strOption "cover";
          color = nullOrStrOption;
        };
        theme = {
          preset = strOption "plan9-classic";
          colors = lib.genAttrs desktopColorRoles (_: nullOrStrOption);
          borderWidth = intOption 4;
        };
        effects = {
          dropShadow = {
            enable = boolOption false;
            offsetX = intOption 4;
            offsetY = intOption 6;
            radius = intOption 8;
            spread = intOption 0;
            color = strOption "#000000";
            opacity = intOption 35;
          };
          windowOpacity = {
            focused = intOption 100;
            unfocused = intOption 100;
          };
        };
        shell.font = {
          source = strOption "builtin";
          family = strOption "mono";
          path = nullOrStrOption;
          scale = intOption 2;
          size = intOption 0;
          lineSpacing = intOption 2;
          padding = intOption 6;
          weight = strOption "normal";
          antialias = boolOption false;
        };
        input = {
          mouse = {
            bindings = mkOption {
              type = types.listOf types.str;
              default = [ ];
            };
            chordWindowMs = intOption 55;
            chordSlopPx = intOption 4;
          };
          scroll = {
            linesPerStep = mkOption {
              type = types.either types.int types.str;
              default = 1;
            };
            invert = boolOption false;
            followsPointer = boolOption true;
            wheel.enable = boolOption true;
          };
        };
      };

      audio = {
        enable = mkOption {
          type = types.bool;
          default = config.services.desktop.enable;
          description = "Initialize #A /dev/audio (defaults to config.services.desktop.enable).";
        };
        exportSink = mkEnableOption "Advertise audio:<instance> beacon for synchronized mesh playback";
        instance = mkOption {
          type = types.str;
          default = config.networking.sysname;
        };
        hwDelayMs = mkOption {
          type = types.ints.unsigned;
          default = 12;
        };
      };

      r9sl = {
        enable = mkEnableOption "#V Plan r9 Subsystem for Linux";
        vcpus = mkOption {
          type = types.ints.positive;
          default = 4;
        };
        memoryMiB = mkOption {
          type = types.ints.positive;
          default = 4096;
        };
        kernel = mkOption {
          type = types.str;
          default =
            if normalizedArch == "aarch64"
            then "/boot/linux/Image"
            else "/boot/linux/bzImage";
        };
        initramfs = mkOption {
          type = types.str;
          default = "/boot/linux/initramfs-waybridge.cpio.zst";
        };
        sharedMounts = mkOption {
          type = types.attrsOf types.str;
          default = { r9host = "/usr"; };
        };
        seamlessWayland = mkOption {
          type = types.bool;
          default = true;
        };
      };

      dmz = {
        web.enable = mkEnableOption "Sandboxed RFNAMEG | RFNOLEGACY WebPKI HTTPS ingress";
        enroll.enable = mkEnableOption "Subordinate .r9enroll public onboarding issuer";
        edge.enable = mkEnableOption "Zero-PSK attenuated public exportfs ingress";
      };

      ccAgent.enable = mkOption {
        type = types.enum [ "auto" "always" "never" ];
        default = "auto";
        description = "r9-cc responder activation policy on /dev/virtio-ports/cc.";
      };
    };

    users.principals = mkOption {
      type = types.attrsOf (types.submodule principalSubmodule);
      default = { };
      description = "Local operator principals and MeshCert UID/group mappings.";
    };
  };

  config = {
    _module.args.pkgs = r9pkgs.pkgs;

    system.assertions = [
      {
        code = "E_INVALID_SYSNAME";
        assertion = isValidSysname config.networking.sysname;
        message = "networking.sysname '${config.networking.sysname}' must be 1..=63 chars of [a-z0-9-]";
      }
      {
        code = "E_TOPOLOGY_CONFLICT";
        assertion = !(config.mesh.authority.enable && config.mesh.join.enable);
        message = "mesh.authority.enable and mesh.join.enable cannot both be true";
      }
      {
        code = "E_TOPOLOGY_UNSET";
        assertion = config.mesh.authority.enable || config.mesh.join.enable;
        message = "either mesh.authority.enable or mesh.join.enable must be true";
      }
      {
        code = "E_INVALID_ED25519_PUB_HEX";
        assertion =
          (config.mesh.authority.rootCaPub == null || isHexString 64 config.mesh.authority.rootCaPub)
          && (config.mesh.join.rootCaPub == null || isHexString 64 config.mesh.join.rootCaPub);
        message = "rootCaPub must be exactly 64 hex characters (32-byte Ed25519 pubkey)";
      }
      {
        code = "E_INLINE_SECRET_FORBIDDEN";
        assertion =
          config.mesh.authority.clusterPskRef == null
          || lib.hasPrefix "nvram://" config.mesh.authority.clusterPskRef
          || lib.hasPrefix "/" config.mesh.authority.clusterPskRef;
        message = "mesh.authority.clusterPskRef must be an 'nvram://' URI or file path, never an inline key";
      }
      {
        code = "E_MISSING_TOKEN_FILE";
        assertion =
          !(config.mesh.join.enable && config.mesh.join.enrollmentMethod == "token-file")
          || (config.mesh.join.tokenFile != null && lib.hasPrefix "/" config.mesh.join.tokenFile);
        message = "mesh.join.tokenFile must be an absolute path when enrollmentMethod == \"token-file\"";
      }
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
        code = "E_DMZ_REQUIRES_SUBORDINATE_MODE";
        assertion =
          !config.services.dmz.enroll.enable
          || (config.mesh.authority.enable && config.mesh.authority.mode == "subordinate-enroll");
        message = "services.dmz.enroll.enable requires mesh.authority.mode = \"subordinate-enroll\"";
      }
      {
        code = "E_DMZ_PRIVILEGE_LEAK";
        assertion =
          let
            privileged = [ "wheel" "compute" "storage" "gpu" ];
            leaked = builtins.any (g: builtins.elem g privileged) config.mesh.authority.attenuatedGroups;
          in
          !config.services.dmz.enroll.enable
          || (config.mesh.authority.attenuatedGroups != [ ] && !leaked);
        message = "DMZ subordinate-enroll authority must declare non-empty attenuatedGroups disjoint from wheel/compute/storage/gpu";
      }
      {
        code = "E_ARGV_LIMIT_128B";
        assertion = builtins.all (kp: builtins.stringLength kp <= 96) config.boot.kernelParams;
        message = "boot.kernelParams entry exceeds 96-byte safe Plan r9 exec argv ceiling";
      }
    ] ++ desktopAssertions ++ packageAssertions;
  };
}
