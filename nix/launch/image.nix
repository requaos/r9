# nix/launch/image.nix — r9Image: a Fossil root disk from an r9 Nix configuration
# (wave LB-3 Task 1 / T8.5).
#
# Interface (exposed as flake output `r9Image.<system>`; a callable attrset):
#
#   r9Image.<system> {
#     configuration,            # path/string to the r9 Nix module (a .nix file)
#     arch,                     # "aarch64" | "x86_64" | "riscv64" (also arm64/amd64/x86-64)
#     kernelProfile,            # boot.kernelProfile the image is built for
#     bootstrap ? false,        # true: no gen-0001; first boot installs in guest
#     installerMode ? null,     # "none" | "full" | "tiny"; null = "full" when
#                               # bootstrap, else "none".  Stages gen-0000 under
#                               # cfg/r9/generations/gen-0000 (factory installer);
#                               # configured images get install-complete bound to
#                               # gen-0001.  "tiny" omits the local package store
#                               # on bootstrap images (remote acquisition wiring).
#     baseManifest ? null,      # override; default desktop-base for *desktop
#                               # kernel profiles, else bootfs (arm64) / chain (amd64)
#     sizeMiB ? 1024,           # root Fossil image size (MiB)
#     budgetMiB ? 128,          # Fossil cache budget passed to mkfossil
#     indexMiB ? 8,             # index disk size when the configuration names one
#     signingSeed ? null,       # 64-hex Ed25519 package-index signing seed; null uses R9_PKG_SIGNING_SEED or the local dev default
#     extraConfigs ? { },       # { "<root path>.nix" = { module = <node module>; overrides ? [ ... ]; }; }
#     extraFiles ? { },         # { "<root path>" = <content or file path>; }
#   } -> derivation
#     $out/root.img             # the Fossil root disk, packed with --verify
#     $out/index.img            # present when boot.root.indexDevice/indexPartition set
#     $out/meta.json            # arch/kernelProfile/base/closure/pubkey/index fields
#
# `r9Image.<system>.pins` exposes the verification derivations.
#
# Every image build validates the configuration by running the host binary of
# r9-rebuild against the staged root (or a scratch root when bootstrap = true).
# A missing package blob therefore fails the build, never the boot.
{ lib, pkgs, toolchain, root ? ../.., system }:

let
  # Package-index signing material is never embedded in generated Nix.  A
  # caller may pass signingSeed explicitly or supply R9_PKG_SIGNING_SEED to
  # the build; omitting both keeps xtask's local development fallback.
  fixedEpoch = "315532800"; # 1980-01-01, the Nix stdenv SOURCE_DATE_EPOCH

  fleetLib = import (root + "/nix/lib/eval-r9-fleet.nix") { inherit lib; };
  r9pkgs = import (root + "/nix/pkgs/r9pkgs.nix");
  rv2Dtb = (import (root + "/nix/firmware/orangepi-rv2.nix") {
    inherit pkgs lib;
    root = root;
  }).rv2Dtb;

  # Derivation source: exclude docs/plan/gate/flake files so their changes do
  # not invalidate cached tool/base-tree builds.  Manifests stay included.
  sourcePath = builtins.path {
    path = root;
    name = "r9-image-source";
    filter = path: _type:
      if toString path == toString root then true
      else
        let
          rel = lib.removePrefix ((toString root) + "/") (toString path);
          parts = lib.splitString "/" rel;
          base = lib.head parts;
          manifestRel = "nix/hardware/boards/orangepi-rv2-extents.manifest";
          manifestAncestor = rel == "nix" || rel == "nix/hardware"
            || rel == "nix/hardware/boards";
        in manifestAncestor || rel == manifestRel
          || !(base == "nix" || base == "gates" || base == "docs"
            || base == ".planning" || base == ".github" || base == ".claude"
            || rel == "flake.nix" || rel == "flake.lock"
            || builtins.any (c: c == "target" || c == ".git") parts);
  };

  # ---- architecture naming -------------------------------------------------
  archInfo = arch:
    let a = builtins.toString arch; in
    if a == "aarch64" || a == "arm64" then {
      nixArch = "aarch64";
      objtype = "arm64";
      buildDir = "aarch64";
      xtaskArch = "aarch64";
      archDir = "aarch64";
    } else if a == "x86_64" || a == "x86-64" || a == "amd64" then {
      nixArch = "x86_64";
      objtype = "amd64";
      buildDir = "x86_64";
      xtaskArch = "x86-64";
      archDir = "x86_64";
    } else if a == "riscv64" then {
      nixArch = "riscv64";
      objtype = "riscv64";
      buildDir = "riscv64";
      xtaskArch = "riscv64";
      archDir = "riscv64";
    } else
      throw "r9Image: unsupported arch '${a}' (want aarch64, x86_64 or riscv64)";

  pickBaseManifest = { ai, kernelProfile, baseManifest }:
    if baseManifest != null then baseManifest
    else if lib.hasSuffix "desktop" kernelProfile || kernelProfile == "virtdesktop-debug" then "desktop-base"
    else if ai.objtype == "arm64" || ai.objtype == "riscv64" then "bootfs"
    else "chain";

  kernelPackageNameFor = profile:
    if profile == "virt" then "kernel-virt"
    else if profile == "virtcpu" then "kernel-virt-cpu"
    else if profile == "virtdesktop" then "kernel-virt-desktop-release"
    else if profile == "virtdesktop-debug" then "kernel-virt-desktop-debug"
    else if profile == "q35" || profile == "q35shell"
      || profile == "q35churnshell" then "kernel-x64"
    else if profile == "q35desktop" then "kernel-q35-desktop-release"
    else if profile == "orangepi_rv2" then "kernel-orangepi-rv2"
    else null;

  # ---- configuration evaluation (Nix side) ---------------------------------
  evalConfiguration = { configurationPath, ai, kernelProfile }:
    let
      evaluated = fleetLib.evalR9Node {
        module = configurationPath;
        arch = ai.nixArch;
        extraModules = [ {
          # The real publisher key is injected by the build script after
          # pkg-publish; its value does not affect package selection.
          mesh.join.rootCaPub = lib.mkForce
            "0000000000000000000000000000000000000000000000000000000000000000";
          system.arch = lib.mkForce ai.nixArch;
          boot.kernelProfile = lib.mkForce kernelProfile;
          boot.nvram.partition = lib.mkDefault "ram-ephemeral";
        } ];
        specialArgs = {
          pkgs = r9pkgs.pkgs;
        };
      };
      spec = evaluated.spec;
    in {
      inherit spec;
      closure = lib.sort builtins.lessThan (lib.unique (
        (spec.environment.systemPackages or [ ])
        ++ (spec.boot.initrd.packages or [ ])
        ++ (spec.environment.sourceTrees or [ ])
      ));
      indexDevice = spec.boot.root.indexDevice or null;
      fossilIndex = spec.services.fossil.indexPartition or null;
      pkgIndex = spec.system.pkgIndex or null;
    };

  # ---- configuration import closure (staged with the image) ----------------
  # The staged configuration is a wrapper that imports configuration.user.nix;
  # relative `.nix` imports of the user module are copied alongside it.
  importRegex = "(\\.{1,2}/[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*\\.nix)";
  scanImports = text:
    map builtins.head
      (builtins.filter builtins.isList (builtins.split importRegex text));

  normalizeRel = p:
    let
      parts = lib.splitString "/" p;
      step = acc: part:
        if part == "" || part == "." then acc
        else if part == ".." then
          if acc == [ ] then [ ] else lib.init acc
        else acc ++ [ part ];
    in builtins.concatStringsSep "/" (lib.foldl' step [ ] parts);

  collectConfigFiles = configuration: rootStageRel:
    let
      configurationPath =
        if builtins.isPath configuration then configuration
        else if builtins.isString configuration then builtins.toPath configuration
        else throw "r9Image: configuration must be a path to a .nix module";
      walk = seen: originFile: stageRel: text:
        let
          tokens = lib.unique (scanImports text);
          walkImport = token:
            let
              nextStageRel =
                normalizeRel ((builtins.dirOf stageRel) + "/" + token);
              originNext = builtins.toPath
                ((builtins.dirOf (toString originFile)) + "/" + token);
            in
              if builtins.pathExists originNext
                 && !(builtins.elem nextStageRel seen)
              then walk (seen ++ [ nextStageRel ]) originNext nextStageRel
                (builtins.readFile originNext)
              else [ ];
        in
          [ { path = stageRel; content = text; } ]
          ++ lib.concatMap walkImport tokens;
      files = walk [ rootStageRel ] configurationPath rootStageRel
        (builtins.readFile configurationPath);
    in {
      inherit configurationPath;
      # Deduplicate by staged path (diamond imports).
      files = lib.foldl'
        (acc: f:
          if lib.any (x: x.path == f.path) acc then acc else acc ++ [ f ])
        [ ] files;
    };

  # ---- base manifests, lockfiles and vendoring -----------------------------
  manifestData = { ai, manifestName }:
    let
      manifestPath =
        root + "/xtask/manifests/${ai.objtype}/${manifestName}.toml";
      exists = builtins.pathExists manifestPath;
      manifest =
        if exists then builtins.fromTOML (builtins.readFile manifestPath)
        else { file = [ ]; };
      entries = manifest.file or [ ];
      rustEntries = lib.filter (f: (f.source or "") == "rust") entries;
      programFromEntry = f:
        let base = builtins.baseNameOf (f.from or ""); in
        lib.removeSuffix ".elf" base;
      programs = lib.unique (map programFromEntry rustEntries);
      lockForEntry = f:
        let
          test = f.test or null;
          prog = programFromEntry f;
        in
          if test == null then
            root + "/sys/src/libstd_r9/examples/${prog}/Cargo.lock"
          else if test == "upstream" then null
          else
            root + "/sys/src/libstd_r9/${test}/Cargo.lock";
      lockFiles = lib.filter (x: x != null) (map lockForEntry rustEntries);
    in {
      inherit manifestPath exists manifest entries rustEntries programs
        lockFiles;
    };

  lockHasSourcePackages = lf:
    let lock = builtins.fromTOML (builtins.readFile lf); in
    builtins.any (p: p ? source) (lock.package or [ ]);

  lockFilesFor = candidates:
    lib.unique (lib.filter
      (lf: lf != null && builtins.pathExists lf && lockHasSourcePackages lf)
      candidates);

  toolchainLockFile = "${toolchain}/lib/rustlib/src/rust/library/Cargo.lock";

  # One cargo vendor directory holding every crate of the given lockfiles.
  # Same-name-version crates come from the same crates.io tarball.
  mkVendor = name: lockFiles:
    let
      dirs = map (lockFile:
        pkgs.rustPlatform.importCargoLock { inherit lockFile; }) lockFiles;
    in
    if lockFiles == [ ] then
      pkgs.runCommand "cargo-vendor-${name}" { } ''
        mkdir -p $out
      ''
    else
      pkgs.runCommand "cargo-vendor-${name}" { } ''
        set -euo pipefail
        mkdir -p "$out"
        for d in ${lib.concatMapStringsSep " " (d: lib.escapeShellArg "${d}") dirs}; do
          for c in "$d"/*; do
            [ -e "$c" ] || continue
            b=$(basename "$c")
            [ "$b" = "Cargo.lock" ] && continue
            if [ ! -e "$out/$b" ]; then
              ln -s "$c" "$out/$b"
            fi
          done
        done
      '';

  cargoEnvSetup = vendor: ''
    export SOURCE_DATE_EPOCH="''${SOURCE_DATE_EPOCH:-${fixedEpoch}}"
    export CARGO_NET_OFFLINE=true
    umask 022
    mkdir -p .cargo
    cat > .cargo/config.toml <<EOF
    [source.crates-io]
    replace-with = "vendored-sources"

    [source.vendored-sources]
    directory = "${vendor}"
    EOF
    # xtask's objcopy(): the toolchain's llvm-objcopy wins over a bare name.
    _r9_objcopy=""
    for _c in ${toolchain}/lib/rustlib/*/bin/llvm-objcopy; do
      if [ -e "$_c" ]; then _r9_objcopy="$_c"; break; fi
    done
    export OBJCOPY="$_r9_objcopy"
  '';

  baseNative = [
    toolchain
    pkgs.bash
    pkgs.coreutils
    pkgs.findutils
    pkgs.gnused
    pkgs.gnugrep
    pkgs.gnutar
    pkgs.diffutils
  ];

  # ---- host tools: r9-rebuild (host), mkfossil and mkpaqfs -----------------
  hostTools = pkgs.stdenv.mkDerivation {
    pname = "r9-image-host-tools";
    version = "0";
    src = sourcePath;
    nativeBuildInputs = baseNative;
    dontFixup = true;
    buildPhase = ''
      runHook preBuild
      set -euo pipefail
      ${cargoEnvSetup (mkVendor "host-tools" (lockFilesFor [
        (root + "/sys/src/libstd_r9/examples/r9-rebuild/Cargo.lock")
        (root + "/tools/mkfossil/Cargo.lock")
        (root + "/tools/r9-mkpaqfs/Cargo.lock")
      ]))}
      cargo build --locked --manifest-path tools/mkfossil/Cargo.toml
      cargo build --locked --release \
        --manifest-path tools/r9-mkpaqfs/Cargo.toml
      cargo build --locked \
        --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p "$out/bin"
      install -m0755 tools/mkfossil/target/debug/mkfossil "$out/bin/mkfossil"
      install -m0755 tools/r9-mkpaqfs/target/release/r9-mkpaqfs \
        "$out/bin/mkpaqfs"
      install -m0755 \
        sys/src/libstd_r9/examples/r9-rebuild/target/debug/r9-rebuild \
        "$out/bin/r9-rebuild"
      runHook postInstall
    '';
  };

  # ---- base tree derivation: assemble a manifest, capture stage + ELFs -----
  baseTreeFor = { ai, manifestName }:
    let
      md = manifestData { inherit ai manifestName; };
      vendorLocks = lockFilesFor (
        [ (root + "/Cargo.lock") toolchainLockFile
          (root + "/sys/src/libstd_r9/examples/r9-rebuild/Cargo.lock") ]
        ++ md.lockFiles);
      vendor = mkVendor "base-${ai.nixArch}-${manifestName}" vendorLocks;
    in
    if !md.exists then
      throw
        "r9Image: base manifest ${md.manifestPath} does not exist. \
         The desktop base tree (xtask/manifests/<objtype>/desktop-base.toml) \
         is T8.4.2/Track 1; until it lands pass baseManifest = \"bootfs\" or \
         \"chain\" for a gate configuration."
    else
      pkgs.stdenv.mkDerivation {
        pname = "r9-base-${manifestName}-${ai.objtype}";
        version = "0";
        src = sourcePath;
        nativeBuildInputs = baseNative;
        dontFixup = true;
        buildPhase = ''
          runHook preBuild
          set -euo pipefail
          ${cargoEnvSetup vendor}
          cargo build --release --locked --package xtask --bin xtask
          XTASK="$PWD/target/release/xtask"
          "$XTASK" image --arch ${ai.xtaskArch} --image ${manifestName} \
            --mkpaqfs ${hostTools}/bin/mkpaqfs
          "$XTASK" std --arch ${ai.xtaskArch} --program r9-rebuild
          STAGE="target/images/${ai.archDir}/${manifestName}.stage"
          [ -d "$STAGE" ] || {
            echo "r9Image: base stage $STAGE was not produced" >&2
            exit 1
          }
          find "$STAGE" -exec ${pkgs.coreutils}/bin/touch -h \
            -d "@$SOURCE_DATE_EPOCH" {} +
          mkdir -p "$out/elfs"
          ${pkgs.gnutar}/bin/tar --numeric-owner --owner=0 --group=0 \
            --sort=name --mtime="@$SOURCE_DATE_EPOCH" \
            -cf "$out/stage.tar" -C "$STAGE" .
          for f in target/std/${ai.archDir}/*.elf; do
            [ -f "$f" ] || continue
            cp "$f" "$out/elfs/$(basename "$f")"
          done
          runHook postBuild
        '';
      };

  # ---- image parts: stage (unpacked root) + packed disk --------------------
  mkParts = args:
    let
      configuration = args.configuration;
      arch = args.arch;
      kernelProfile = args.kernelProfile;
      bootstrap = args.bootstrap or false;
      installerModeRaw =
        args.installerMode or (if bootstrap then "full" else "none");
      installerMode =
        if builtins.elem installerModeRaw [ "none" "full" "tiny" ]
        then installerModeRaw
        else throw "r9Image: installerMode must be none, full or tiny (got ${toString installerModeRaw})";
      installerEnabled = installerMode != "none";
      baseManifest = args.baseManifest or null;
      sizeMiB = args.sizeMiB or 1024;
      budgetMiB = args.budgetMiB or 128;
      indexMiB = args.indexMiB or 8;
      signingSeed = args.signingSeed or null;
      extraConfigs = args.extraConfigs or { };
      extraFiles = args.extraFiles or { };
      faultDeleteBlob = args._faultDeleteBlob or false;

      ai = archInfo arch;
      manifestName = pickBaseManifest { inherit ai kernelProfile baseManifest; };

      # gen-0000 installer binaries are the minimal wizard runtime, not the
      # configured package closure: inst, factotum, meshsetup, nettools
      # (installed also as ipconfig for DHCP/static/SLAAC configuration), rio
      # (the window system the r9-gpui wizard draws in on a display) and ls
      # (a shell's basic listing when the wizard is quit) when their example
      # crates exist (the orchestrator adds meshsetup to r9pkgs/profile).
      installerPrograms =
        if !installerEnabled then [ ]
        else lib.filter
          (prog: builtins.pathExists
            (root + "/sys/src/libstd_r9/examples/${prog}/Cargo.toml"))
          [ "inst" "factotum" "meshsetup" "nettools" "rio" "ls" ];
      installerProgramLocks =
        if !installerEnabled then [ ]
        else lib.filter (path: builtins.pathExists path)
          (map (prog: root + "/sys/src/libstd_r9/examples/${prog}/Cargo.lock")
            installerPrograms);
      installerDigest =
        builtins.hashString "sha256" "r9-installer-${ai.nixArch}-${installerMode}";

      primaryBundle = collectConfigFiles configuration "cfg/r9/configuration.user.nix";
      configurationPath = primaryBundle.configurationPath;

      eval = evalConfiguration { inherit configurationPath ai kernelProfile; };
      closure = eval.closure;
      indexDevice =
        if eval.indexDevice != null then eval.indexDevice else eval.fossilIndex;
      hasIndex = indexDevice != null;

      normalizeExtraConfig = raw:
        if lib.isPath raw || lib.isString raw then
          { module = raw; overrides = [ ]; }
        else
          { module = raw.module; overrides = raw.overrides or [ ]; };

      extraSpecs = lib.mapAttrsToList (dest: raw:
        let
          cfg = normalizeExtraConfig raw;
          userRel = lib.removeSuffix ".nix" dest + ".user.nix";
          bundle = collectConfigFiles cfg.module userRel;
          cfgEval = evalConfiguration {
            configurationPath = bundle.configurationPath;
            inherit ai kernelProfile;
          };
          pkgIndex =
            if (cfgEval.pkgIndex or null) == null then "/cfg/r9/pkgs.idx"
            else cfgEval.pkgIndex;
          overrides = map (o:
            let
              crate =
                if builtins.hasAttr o.name r9pkgs.catalog
                then r9pkgs.catalog.${o.name}.binary_crate
                else null;
            in
            if crate == null then
              throw "r9Image: extraConfigs override ${o.name}: not a binary catalog package"
            else
              o // { inherit crate; }) cfg.overrides;
        in {
          inherit dest userRel bundle cfgEval pkgIndex overrides;
        }) extraConfigs;

      allConfigFiles = lib.foldl' (acc: f:
        if lib.any (x: x.path == f.path) acc then
          if (lib.findFirst (x: x.path == f.path) null acc).content == f.content
          then acc
          else throw "r9Image: two configs stage different content at ${f.path}"
        else acc ++ [ f ]) [ ]
        (primaryBundle.files ++ lib.concatMap (e: e.bundle.files) extraSpecs);
      configBundle = pkgs.writeText "r9-config-bundle.json"
        (builtins.toJSON { files = allConfigFiles; });

      primaryExtraSpecs = lib.filter (e: e.pkgIndex == "/cfg/r9/pkgs.idx") extraSpecs;
      extraIndexPaths = lib.unique (lib.filter (p: p != "/cfg/r9/pkgs.idx")
        (map (e: e.pkgIndex) extraSpecs));
      primaryPublish = {
        indexStagePath = "cfg/r9/pkgs.idx";
        indexFile = "pkgs.idx";
        logFile = "publish.log";
        alias = "pkgs";
        closure = lib.sort builtins.lessThan (lib.unique
          (closure ++ lib.concatMap (e: e.cfgEval.closure) primaryExtraSpecs));
        overrides = lib.concatMap (e: e.overrides) primaryExtraSpecs;
      };
      extraPublishes = lib.imap0 (i: p:
        let entries = lib.filter (e: e.pkgIndex == p) extraSpecs; in {
          indexStagePath = lib.removePrefix "/" p;
          indexFile = "extra-${toString i}.idx";
          logFile = "extra-${toString i}.idx.log";
          alias = lib.removeSuffix ".idx" (baseNameOf p);
          closure = lib.sort builtins.lessThan (lib.unique
            (lib.concatMap (e: e.cfgEval.closure) entries));
          overrides = lib.concatMap (e: e.overrides) entries;
        }) extraIndexPaths;
      publishes = [ primaryPublish ] ++ extraPublishes;
      allOverrides = lib.concatMap (g: g.overrides) publishes;

      closureCsv = lib.concatStringsSep "," primaryPublish.closure;
      closureGuard =
        if primaryPublish.closure == [ ] then
          throw "r9Image: configuration package closure is empty"
        else closureCsv;

      allClosures = lib.sort builtins.lessThan (lib.unique
        (closure ++ lib.concatMap (e: e.cfgEval.closure) extraSpecs));
      closureCrates = lib.unique (lib.filter (x: x != null)
        (map (name:
          if builtins.hasAttr name r9pkgs.catalog
          then r9pkgs.catalog.${name}.binary_crate
          else null) allClosures));
      cratesToBuild = lib.filter (c:
        c != "r9-rebuild" && !(builtins.elem c md.programs)) closureCrates;

      md = manifestData { inherit ai manifestName; };
      baseTree = baseTreeFor { inherit ai manifestName; };

      stageVendorLocks = lockFilesFor (
        [ (root + "/Cargo.lock") ]
        ++ (if cratesToBuild != [ ] || (installerEnabled && installerPrograms != [ ])
            then [ toolchainLockFile ] else [ ])
        ++ installerProgramLocks
        ++ map (c: root + "/sys/src/libstd_r9/examples/${c}/Cargo.lock")
          cratesToBuild);
      stageVendor = mkVendor "image-${ai.nixArch}-${manifestName}" stageVendorLocks;

      normalizeExtraFile = value:
        if lib.isPath value then
          { source = value; content = ""; size = null; mode = "0644"; }
        else if builtins.isString value && lib.hasPrefix builtins.storeDir value
          && builtins.pathExists value then
          # A store path as a string (builtins.path on a run-time path):
          # a source, file or directory, never file content.
          { source = value; content = ""; size = null; mode = "0644"; }
        else if builtins.isString value then
          { content = toString value; size = null; mode = "0644"; }
        else
          { content = value.content or ""; size = value.size or null; mode = value.mode or "0644"; };

      extrasManifest = pkgs.writeText "r9-image-extras.json" (builtins.toJSON {
        extraFiles = lib.mapAttrsToList (dest: value:
          let f = normalizeExtraFile value; in {
            path = dest;
            source = f.source or null;
            inherit (f) content size mode;
          }) extraFiles;
        publishes = map (g: {
          inherit (g) indexFile alias indexStagePath;
        }) publishes;
      });

      indexDir = path:
        builtins.concatStringsSep "/"
          (lib.init (lib.splitString "/" path));

      signingSeedArg =
        if signingSeed == null then ""
        else "--signing-seed ${signingSeed}";
      overrideFlags = g:
        lib.concatMapStringsSep " "
          (o: "--override ${lib.escapeShellArg "${o.name}=${o.version}:"}\"$PWD/publish/override-${o.name}.elf\"")
          g.overrides;

      publishCommand = g: ''
        "$XTASK" pkg-publish --arch ${ai.xtaskArch} \
          --only ${lib.escapeShellArg (lib.concatStringsSep "," g.closure)} \
          --out "$PWD/publish/${g.indexFile}" \
          --venti-dir "$PWD/publish/pkgs-store" \
          ${signingSeedArg} \
          --elf-dir "$PWD/elfs" ${overrideFlags g} \
          > publish/${g.logFile} 2>&1 || {
            ${pkgs.coreutils}/bin/tail -80 publish/${g.logFile} >&2
            exit 1
          }
      '';

      overrideSetup = lib.concatMapStrings (o: ''
        _crate=${lib.escapeShellArg o.crate}
        if [ ! -f "elfs/$_crate.elf" ]; then
          "$XTASK" std --arch ${ai.xtaskArch} --program "$_crate"
          cp -L "target/std/${ai.archDir}/$_crate.elf" "elfs/$_crate.elf"
        fi
        cp -L "elfs/$_crate.elf" "publish/override-${o.name}.elf"
        chmod u+w "publish/override-${o.name}.elf"
        printf '%s' ${lib.escapeShellArg o.append} >> "publish/override-${o.name}.elf"
      '') allOverrides;

      publishExtraCommands = lib.concatMapStrings (g: ''
        ${publishCommand g}
        PUB2=$(${pkgs.gnused}/bin/sed -n \
          's/.*pubkey=\([0-9a-f]\{64\}\).*/\1/p' publish/${g.logFile} \
          | ${pkgs.coreutils}/bin/tail -1)
        if [ -z "$PUB2" ]; then
          cat publish/${g.logFile} >&2
          echo "r9Image: pkg-publish printed no pubkey" >&2
          exit 1
        fi
        if [ "$PUB2" != "$PUB" ]; then
          echo "r9Image: publisher keys differ for ${g.indexStagePath}" >&2
          exit 1
        fi
        mkdir -p stage/${indexDir g.indexStagePath}
        cp publish/${g.indexFile} stage/${g.indexStagePath}
        chmod 0644 stage/${g.indexStagePath}
      '') extraPublishes;

      configSpecs = [ {
        dest = "cfg/r9/configuration.nix";
        userRel = "cfg/r9/configuration.user.nix";
      } ] ++ map (e: { inherit (e) dest userRel; }) extraSpecs;

      wrapperCommands = lib.concatMapStrings (s: ''
        mkdir -p stage/${indexDir s.dest}
        cat > stage/${s.dest} <<EOF
{ config, lib, pkgs, ... }:
{
  imports = [ ./${baseNameOf s.userRel} ];
  mesh.join.rootCaPub = lib.mkForce "$PUB";
  system.pkgIndexPubkey = lib.mkForce "$PUB";
  system.arch = lib.mkForce "${ai.nixArch}";
  boot.kernelProfile = lib.mkForce "${kernelProfile}";
  # r9Image builds a raw Fossil root with no r9nvram partition or file
  # unless the node names one explicitly; default to the ephemeral vault
  # so boot-activate does not try to open a nonexistent /dev/sdC0 path.
  boot.nvram.partition = lib.mkDefault "ram-ephemeral";
}
EOF
        chmod 0644 stage/${s.dest}
      '') configSpecs;

      installerStageCommands =
        if !installerEnabled then ""
        else ''
          # ---- gen-0000: dedicated factory installer generation ----------
          # Minimal installer namespace: no configured desktop session units,
          # no CPU/export listeners and no authenticated state.  The wizard
          # (inst) and r9-rebuild/meshsetup live in the generation's sw tree;
          # termrc/cpurc bind gen-0000/sw/$cputype/bin in the installer session.
          mkdir -p stage/cfg/r9/generations/gen-0000/svc \
            stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin
          chmod 0755 stage/cfg/r9/generations/gen-0000 \
            stage/cfg/r9/generations/gen-0000/svc \
            stage/cfg/r9/generations/gen-0000/sw \
            stage/cfg/r9/generations/gen-0000/sw/${ai.objtype} \
            stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin
          ${lib.concatMapStringsSep "\n" (prog: ''
            "$XTASK" std --arch ${ai.xtaskArch} --program ${lib.escapeShellArg prog}
            cp -L "target/std/${ai.archDir}/${prog}.elf" \
              "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/${prog}"
            chmod 0755 "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/${prog}"
          '') installerPrograms}
          if [ ! -x "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/nettools" ]; then
            echo "r9Image installer: gen-0000 networking support (nettools) missing" >&2
            exit 1
          fi
          cp -L "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/nettools" \
            "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ipconfig"
          mkdir -p "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ip"
          cp -L "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/nettools" \
            "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ip/ipconfig"
          chmod 0755 \
            "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ipconfig" \
            "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ip/ipconfig"
          if [ -e elfs/r9-rebuild.elf ]; then
            cp -L elfs/r9-rebuild.elf \
              stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/r9-rebuild
            chmod 0755 stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/r9-rebuild
          else
            "$XTASK" std --arch ${ai.xtaskArch} --program r9-rebuild
            cp -L target/std/${ai.archDir}/r9-rebuild.elf \
              stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/r9-rebuild
            chmod 0755 stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/r9-rebuild
          fi
          for prog in rc bind cat echo coreutils; do
            if [ -e "elfs/$prog.elf" ]; then
              cp -L "elfs/$prog.elf" \
                "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/$prog"
              chmod 0755 "stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/$prog"
            fi
          done
          printf '%s\n' \
            'R9INSTALLER01' \
            'mode=${installerMode}' \
            'arch=${ai.nixArch}' \
            'generation=gen-0000' \
            'marker=/cfg/r9/install-complete' \
            > stage/cfg/r9/generations/gen-0000/installer.manifest
          printf 'pkg_pubkey=%s\n' "$PUB" \
            >> stage/cfg/r9/generations/gen-0000/installer.manifest
          chmod 0644 stage/cfg/r9/generations/gen-0000/installer.manifest
          printf '%s\n' \
            '# version=1 gen=0 sysname=installer domain=glenda.r9 arch=${ai.nixArch} nvram=ram-ephemeral rootfs= kernel= unlock=ephemeral digest=${installerDigest}' \
            > stage/cfg/r9/generations/gen-0000/service.manifest
          chmod 0644 stage/cfg/r9/generations/gen-0000/service.manifest
          printf '%s\n' '${installerDigest}' \
            > stage/cfg/r9/generations/gen-0000/digest.blake3
          chmod 0644 stage/cfg/r9/generations/gen-0000/digest.blake3
          cat > stage/cfg/r9/generations/gen-0000/svc/plan9.ini.frag <<'EOF'
bootargs=fossil!#S/sdF0/fossil
fossilbudget=64
meshscale=
debug=
smp=2
console=uart
aeadloopback=false
r9_unlock=ephemeral
EOF
          cat > stage/cfg/r9/generations/gen-0000/svc/installer.namespace <<'EOF'
# Minimal gen-0000 installer namespace: no #I/#l network binds, no
# authenticated desktop session, no CPU/export listeners.
bind -c #e /env
bind #d /fd
bind #p /proc
bind -c #s /srv
bind -a #c /dev
bind /cfg/r9/generations/gen-0000/sw/$objtype/bin /bin
EOF
          chmod 0644 stage/cfg/r9/generations/gen-0000/svc/plan9.ini.frag \
            stage/cfg/r9/generations/gen-0000/svc/installer.namespace
          # The full v1 desktop.cfg the codec validates (the fixture is
          # decoded and round-tripped by r9-desktop-config's startup test):
          # one full-screen startup window running `inst` in its rio shell.
          cp sys/src/lib/r9-desktop-config/fixtures/gen-0000-installer.cfg \
            stage/cfg/r9/generations/gen-0000/svc/desktop.cfg
          chmod 0644 stage/cfg/r9/generations/gen-0000/svc/desktop.cfg
          if [ -d sys/src/libstd_r9/examples/inst/assets ]; then
            mkdir -p stage/cfg/r9/generations/gen-0000/inst
            cp -R sys/src/libstd_r9/examples/inst/assets \
              stage/cfg/r9/generations/gen-0000/inst/assets
          fi
          # The installer wizard's face: the same Hack Nerd Font Mono and
          # DejaVu Sans Mono fallback the desktop carries, under the paths
          # r9-font reads when no configured generation names a face.
          mkdir -p stage/lib/font/ttf
          cp xtask/fixtures/fonts/nerd/HackNerdFontMono-Regular.ttf \
            xtask/fixtures/fonts/nerd/DejaVuSansMNerdFontMono-Regular.ttf \
            stage/lib/font/ttf/
          chmod 0644 stage/lib/font/ttf/HackNerdFontMono-Regular.ttf \
            stage/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf
        '';

      stageNative = baseNative ++ [ pkgs.python3 ];

      stageDrv = pkgs.stdenv.mkDerivation {
        pname = "r9-image-stage-${ai.objtype}-${manifestName}";
        version = "0";
        src = sourcePath;
        nativeBuildInputs = stageNative;
        dontFixup = true;
        buildPhase = ''
          runHook preBuild
          set -euo pipefail
          ${cargoEnvSetup stageVendor}
          mkdir -p stage
          ${pkgs.gnutar}/bin/tar -xpf ${baseTree}/stage.tar -C stage
          mkdir -p stage/cfg/r9/pkgs-store stage/cfg/r9/generations \
            stage/adm stage/lib/face stage/sys/log stage/tmp stage/mnt/web \
            stage/rc/bin stage/${ai.objtype}/bin
          chmod 0755 stage stage/cfg stage/cfg/r9 stage/cfg/r9/pkgs-store \
            stage/cfg/r9/generations stage/adm stage/lib stage/lib/face \
            stage/sys stage/sys/log stage/tmp stage/mnt stage/mnt/web \
            stage/rc stage/rc/bin stage/${ai.objtype} stage/${ai.objtype}/bin

          ${lib.optionalString (ai.nixArch == "riscv64" && kernelProfile == "orangepi_rv2") ''
            mkdir -p stage/boot/spacemit
            cp ${rv2Dtb}/k1-orangepi-rv2.dtb stage/boot/spacemit/k1-orangepi-rv2.dtb
            chmod 0644 stage/boot/spacemit/k1-orangepi-rv2.dtb
            cmp ${rv2Dtb}/k1-orangepi-rv2.dtb stage/boot/spacemit/k1-orangepi-rv2.dtb
          ''}

          # Stage the user configuration and its relative .nix imports.
          ${pkgs.python3}/bin/python3 - ${configBundle} <<'PY'
import json, os, sys
with open(sys.argv[1]) as fh:
    bundle = json.load(fh)
for item in bundle["files"]:
    dest = os.path.join("stage", item["path"])
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w") as out:
        out.write(item["content"])
    os.chmod(dest, 0o644)
PY

          # Launch base overlay (README.md section 2, correction 8): bootfs and
          # chain need termrc/cpurc supplied here; desktop-base stages its own
          # desktop session termrc (and cpurc), whose manifest wins.
          if [ "${manifestName}" != "desktop-base" ]; then
            cp xtask/fixtures/root/rc/launch-base/termrc stage/rc/bin/termrc
            cp xtask/fixtures/root/rc/launch-base/cpurc stage/rc/bin/cpurc
          fi
          cp xtask/fixtures/root/build/${ai.buildDir}/r9-bootstrap \
            stage/rc/bin/r9-bootstrap
          chmod 0755 stage/rc/bin/termrc stage/rc/bin/cpurc \
            stage/rc/bin/r9-bootstrap
          cp ${baseTree}/elfs/r9-rebuild.elf \
            stage/${ai.objtype}/bin/r9-rebuild
          chmod 0755 stage/${ai.objtype}/bin/r9-rebuild
          if [ ${if ai.nixArch == "x86_64" then "1" else "0"} = "1" ] \
            && [ -e ${baseTree}/elfs/coreutils.elf ]; then
            cp ${baseTree}/elfs/coreutils.elf stage/${ai.objtype}/bin/test
            cp ${baseTree}/elfs/coreutils.elf stage/${ai.objtype}/bin/hcmp
            chmod 0755 stage/${ai.objtype}/bin/test \
              stage/${ai.objtype}/bin/hcmp
          fi
          if [ ${if ai.nixArch == "x86_64" then "1" else "0"} = "1" ] \
            && [ -e ${baseTree}/elfs/nettools.elf ]; then
            mkdir -p stage/${ai.objtype}/bin/ip
            cp ${baseTree}/elfs/nettools.elf \
              stage/${ai.objtype}/bin/ip/ipconfig
            chmod 0755 stage/${ai.objtype}/bin/ip/ipconfig
          fi
          if [ ! -e stage/adm/users ]; then
            printf '0:glenda:secret:Glenda McGlashan:adm\n' > stage/adm/users
            chmod 0644 stage/adm/users
          fi

          # Prebuilt ELFs (base tree + guest r9-rebuild) for pkg-publish.
          mkdir -p elfs publish
          for f in ${baseTree}/elfs/*.elf; do
            [ -e "$f" ] || continue
            ln -sfn "$f" "elfs/$(basename "$f")"
          done

          cargo build --release --locked --package xtask --bin xtask
          XTASK="$PWD/target/release/xtask"
          ${overrideSetup}
          ${publishCommand primaryPublish}
          PUB=$(${pkgs.gnused}/bin/sed -n \
            's/.*pubkey=\([0-9a-f]\{64\}\).*/\1/p' publish/${primaryPublish.logFile} \
            | ${pkgs.coreutils}/bin/tail -1)
          if [ -z "$PUB" ]; then
            cat publish/${primaryPublish.logFile} >&2
            echo "r9Image: pkg-publish printed no pubkey" >&2
            exit 1
          fi
          ${publishExtraCommands}

          cp publish/pkgs.idx stage/cfg/r9/pkgs.idx
          chmod 0644 stage/cfg/r9/pkgs.idx
          for f in publish/pkgs-store/*; do
            if [ -f "$f" ]; then
              cp "$f" "stage/cfg/r9/pkgs-store/$(basename "$f")"
              chmod 0644 "stage/cfg/r9/pkgs-store/$(basename "$f")"
            fi
          done

          # Wrapper configurations with the publisher pubkey injected.
          ${wrapperCommands}

          ${pkgs.python3}/bin/python3 - ${extrasManifest} "$PUB" "$PWD/publish" "$PWD/stage" ${ai.nixArch} ${ai.objtype} <<'PY'
import json, os, re, sys
manifest_path, pub, publish_dir, stage, arch, objtype = sys.argv[1:7]
with open(manifest_path) as fh:
    data = json.load(fh)
scores = {}
for group in data["publishes"]:
    table = {}
    with open(os.path.join(publish_dir, group["indexFile"])) as fh:
        for line in fh:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 4 and parts[0] == "pkg":
                table[parts[1]] = parts[3]
    scores[group["alias"]] = table
token = re.compile(r"@(ROOT_CA_PUB|OBJTYPE|ARCH|SCORE:([A-Za-z0-9._-]+):([A-Za-z0-9._-]+))@")
binary_token = re.compile(token.pattern.encode("ascii"))
def substitute(match):
    groups = tuple(group.decode("ascii") if isinstance(group, bytes) else group
                   for group in match.groups())
    name = groups[0]
    if name == "ROOT_CA_PUB":
        replacement = pub
    elif name == "OBJTYPE":
        replacement = objtype
    elif name == "ARCH":
        replacement = arch
    else:
        alias, pkg = groups[1], groups[2]
        if alias not in scores or pkg not in scores[alias]:
            raise SystemExit(f"r9Image: extra file token {match.group(0)}: no score")
        replacement = scores[alias][pkg]
    return replacement.encode("ascii") if isinstance(match.group(0), bytes) else replacement
for item in data["extraFiles"]:
    rel = item["path"]
    if rel.startswith("/") or ".." in rel.split("/"):
        raise SystemExit(f"r9Image: bad extra file path {rel}")
    dest = os.path.join(stage, rel)
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    if item.get("source") is not None and os.path.isdir(item["source"]):
        # A directory source stages its whole tree under dest, each file with
        # its own mode and verbatim bytes (no token substitution: a fixture
        # tree carries keys).
        src_root = item["source"]
        for root_dir, _dirs, files in os.walk(src_root):
            for fname in files:
                sp = os.path.join(root_dir, fname)
                d = os.path.join(dest, os.path.relpath(sp, src_root))
                os.makedirs(os.path.dirname(d), exist_ok=True)
                with open(sp, "rb") as src:
                    content = src.read()
                with open(d, "wb") as out:
                    out.write(content)
                os.chmod(d, os.stat(sp).st_mode & 0o777)
    elif item.get("source") is not None:
        with open(item["source"], "rb") as src:
            content = src.read()
        with open(dest, "wb") as out:
            out.write(binary_token.sub(substitute, content))
        if item.get("size") is not None:
            os.truncate(dest, int(item["size"]))
        os.chmod(dest, int(item.get("mode", "0644"), 8))
    else:
        with open(dest, "w") as out:
            out.write(token.sub(substitute, item["content"]))
        if item.get("size") is not None:
            os.truncate(dest, int(item["size"]))
        os.chmod(dest, int(item.get("mode", "0644"), 8))
PY

          ${installerStageCommands}

          if [ ${if faultDeleteBlob then "1" else "0"} = "1" ]; then
            rm -f stage/cfg/r9/pkgs-store/*
          fi

          # Build-time contract assertion: realize/validate with host
          # r9-rebuild.  bootstrap images validate against a scratch root so
          # the shipped stage has no generation; missing blobs fail here.
          if [ ${if bootstrap then "1" else "0"} = "1" ]; then
            rm -rf validate
            mkdir -p validate/cfg/r9
            cp stage/cfg/r9/pkgs.idx validate/cfg/r9/pkgs.idx
            cp -a stage/cfg/r9/pkgs-store validate/cfg/r9/pkgs-store
            ${hostTools}/bin/r9-rebuild install \
              --config "$PWD/stage/cfg/r9/configuration.nix" \
              --root "$PWD/validate" --yes --arch ${ai.nixArch}
            rm -rf validate
          else
            ${hostTools}/bin/r9-rebuild install \
              --config "$PWD/stage/cfg/r9/configuration.nix" \
              --root "$PWD/stage" --yes --arch ${ai.nixArch}
          fi

          # A configured image that carries the factory installer generation
          # boots configured only with an explicit install-complete marker
          # bound to its current generation.
          if [ ${if installerEnabled && !bootstrap then "1" else "0"} = "1" ]; then
            cur=$(${pkgs.coreutils}/bin/cat stage/cfg/r9/current)
            digest=$(${pkgs.coreutils}/bin/cat "stage/cfg/r9/generations/$cur/digest.blake3")
            printf 'R9INSTALL01\n%s\n%s\n' "$cur" "$digest" \
              > stage/cfg/r9/install-complete
            chmod 0644 stage/cfg/r9/install-complete
          fi

          # Tiny installer: validation used the local package store, but the
          # shipped bootstrap image carries no default package set; the guest
          # fetches the verified remote index/closure after networking.
          if [ ${if installerMode == "tiny" && bootstrap then "1" else "0"} = "1" ]; then
            rm -f stage/cfg/r9/pkgs-store/*
            rm -f stage/cfg/r9/pkgs.idx
          fi

          find stage -exec ${pkgs.coreutils}/bin/touch -h \
            -d "@$SOURCE_DATE_EPOCH" {} +
          mkdir -p "$out"
          ${pkgs.gnutar}/bin/tar --numeric-owner --owner=0 --group=0 \
            --sort=name --mtime="@$SOURCE_DATE_EPOCH" \
            -cf "$out/stage.tar" -C stage .
          printf '%s\n' "$PUB" > "$out/pubkey"
          runHook postBuild
        '';
      };

      packNative = [ pkgs.bash pkgs.coreutils pkgs.findutils pkgs.gnutar ];
      archiveSize = toString sizeMiB;
      budget = toString budgetMiB;
      indexSize = toString indexMiB;

      imageDrv = pkgs.stdenv.mkDerivation {
        pname = "r9-image-${ai.objtype}-${manifestName}";
        version = "0";
        dontUnpack = true;
        nativeBuildInputs = packNative;
        dontFixup = true;
        buildPhase = ''
          runHook preBuild
          set -euo pipefail
          umask 022
          mkdir -p stage "$out"
          ${pkgs.gnutar}/bin/tar -xpf ${stageDrv}/stage.tar -C stage
          find stage -exec ${pkgs.coreutils}/bin/touch -h \
            -d "@${fixedEpoch}" {} +
          if [ ${if hasIndex then "1" else "0"} = "1" ]; then
            ${hostTools}/bin/mkfossil --from "$PWD/stage" \
              --out "$out/root.img" --size-mib ${archiveSize} \
              --budget-mib ${budget} \
              --index-out "$out/index.img" --index-mib ${indexSize} --verify
          else
            ${hostTools}/bin/mkfossil --from "$PWD/stage" \
              --out "$out/root.img" --size-mib ${archiveSize} \
              --budget-mib ${budget} --verify
          fi
          PUB=$(cat ${stageDrv}/pubkey)
          cat > "$out/meta.json" <<EOF
          {
            "arch": ${builtins.toJSON ai.nixArch},
            "nixArch": ${builtins.toJSON ai.nixArch},
            "objtype": ${builtins.toJSON ai.objtype},
            "kernelProfile": ${builtins.toJSON kernelProfile},
            "bootstrap": ${if bootstrap then "true" else "false"},
            "installerMode": ${builtins.toJSON installerMode},
            "installerGeneration": ${if installerEnabled then "\"gen-0000\"" else "null"},
            "baseManifest": ${builtins.toJSON manifestName},
            "dtb": ${if ai.nixArch == "riscv64" && kernelProfile == "orangepi_rv2" then "\"/boot/spacemit/k1-orangepi-rv2.dtb\"" else "null"},
            "rootImage": "root.img",
            "indexImage": ${if hasIndex then "\"index.img\"" else "null"},
            "indexDevice": ${if indexDevice == null then "null" else builtins.toJSON indexDevice},
            "indexMiB": ${if hasIndex then indexSize else "null"},
            "sizeMiB": ${archiveSize},
            "budgetMiB": ${budget},
            "closure": ${builtins.toJSON closure},
            "pubkey": "$PUB"
          }
          EOF
          runHook postBuild
        '';
        passthru = {
          inherit (ai) nixArch objtype buildDir;
          arch = ai.nixArch;
          inherit kernelProfile bootstrap closure hasIndex indexDevice installerMode;
          installerGeneration = if installerEnabled then "gen-0000" else null;
          baseManifest = manifestName;
          rootImage = "root.img";
          indexImage = if hasIndex then "index.img" else null;
          metaFile = "meta.json";
          signingSeed = signingSeed;
          kernelPackageName = kernelPackageNameFor kernelProfile;
        };
      };
    in {
      inherit stageDrv imageDrv ai manifestName closure indexDevice hasIndex;
      stage = stageDrv;
      image = imageDrv;
    };

  build = args: (mkParts args).image;

  # ---- pins ----------------------------------------------------------------
  singleConfigText = ''
    { config, lib, pkgs, ... }:
    {
      networking = { sysname = "pin01"; domain = "glenda.r9"; };
      mesh.join.enable = true;
      services.cpu.migration.enable = false;
      services.crlsync.enable = false;
      programs.git.enable = false;
      boot.initrd.packages = [ "boot" ];
      environment.systemPackages = [ "boot" ];
      system.stateVersion = "2026.12";
    }
  '';
  singleConfig = builtins.toFile "r9-image-pin-single.nix" singleConfigText;

  mkSinglePackagePin = { arch, kernelProfile }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-single-${ai.nixArch}" {
      nativeBuildInputs = [
        pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.gnugrep pkgs.gnused
        pkgs.diffutils pkgs.findutils
      ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage

      test -s ${parts.image}/root.img
      test -s ${parts.image}/meta.json
      ${pkgs.gnugrep}/bin/grep -q '"arch": "${ai.nixArch}"' ${parts.image}/meta.json
      ${pkgs.gnugrep}/bin/grep -q '"baseManifest": "${parts.manifestName}"' ${parts.image}/meta.json

      test -f stage/cfg/r9/configuration.nix
      test -f stage/cfg/r9/configuration.user.nix
      test -f stage/cfg/r9/pkgs.idx
      ${pkgs.gnugrep}/bin/grep -Eq \
        'mesh\.join\.rootCaPub = lib\.mkForce "[0-9a-f]{64}"' \
        stage/cfg/r9/configuration.nix
      ${pkgs.gnugrep}/bin/grep -q \
        'boot\.nvram\.partition = lib\.mkDefault "ram-ephemeral";' \
        stage/cfg/r9/configuration.nix
      ${pkgs.gnugrep}/bin/grep -q 'nvram=ram-ephemeral' \
        stage/cfg/r9/generations/gen-0001/service.manifest
      if ${pkgs.gnugrep}/bin/grep -q \
        '0000000000000000000000000000000000000000000000000000000000000000' \
        stage/cfg/r9/configuration.nix; then
        echo "r9Image pin: configuration still carries the placeholder pubkey" >&2
        exit 1
      fi
      ${pkgs.gnugrep}/bin/grep -q \
        'system\.arch = lib\.mkForce "${ai.nixArch}"' \
        stage/cfg/r9/configuration.nix
      ${pkgs.gnugrep}/bin/grep -q \
        'boot\.kernelProfile = lib\.mkForce "${kernelProfile}"' \
        stage/cfg/r9/configuration.nix

      SCORE=$(${pkgs.gnugrep}/bin/grep -E $'^pkg\tboot\t' \
        stage/cfg/r9/pkgs.idx | ${pkgs.coreutils}/bin/cut -f4)
      test -n "$SCORE"
      test -s "stage/cfg/r9/pkgs-store/$SCORE"
      test -f "stage/cfg/r9/generations/gen-0001/sw/${ai.objtype}/bin/boot"
      cmp "stage/cfg/r9/generations/gen-0001/sw/${ai.objtype}/bin/boot" \
        "stage/cfg/r9/pkgs-store/$SCORE"
      ${pkgs.gnugrep}/bin/grep -qx gen-0001 stage/cfg/r9/current
      ${pkgs.gnugrep}/bin/grep -q "boot 0.1.0 $SCORE" \
        stage/cfg/r9/generations/gen-0001/pkgs.lock

      for f in \
        ${ai.objtype}/init \
        ${ai.objtype}/bin/rc \
        ${ai.objtype}/bin/r9-rebuild \
        ${ai.objtype}/bin/bind \
        ${ai.objtype}/bin/cat \
        ${ai.objtype}/bin/test \
        rc/lib/rcmain \
        lib/namespace \
        adm/timezone/local \
        adm/users \
        rc/bin/r9-bootstrap \
        rc/bin/termrc \
        rc/bin/cpurc; do
        test -f "stage/$f"
      done
      test -x "stage/${ai.objtype}/init"
      test -x "stage/${ai.objtype}/bin/r9-rebuild"
      test -x stage/rc/bin/r9-bootstrap
      cmp stage/rc/bin/termrc \
        ${root + "/xtask/fixtures/root/rc/launch-base/termrc"}
      cmp stage/rc/bin/cpurc \
        ${root + "/xtask/fixtures/root/rc/launch-base/cpurc"}
      ${pkgs.gnugrep}/bin/grep -q 'r9-rebuild boot-activate' \
        stage/rc/bin/termrc
      ${pkgs.gnugrep}/bin/grep -q 'exec rc -i' stage/rc/bin/termrc
      touch $out
    '';

  # desktop-base stages its own session termrc (xtask/fixtures/desktop/termrc);
  # the launch-base overlay must not clobber it.
  mkDesktopTermrcPin = { arch, kernelProfile }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
        baseManifest = "desktop-base";
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-desktop-termrc-${ai.nixArch}" {
      nativeBuildInputs = [
        pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.gnugrep pkgs.diffutils
      ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage
      test -f stage/rc/bin/termrc
      test -f stage/rc/bin/cpurc
      cmp stage/rc/bin/termrc ${root + "/xtask/fixtures/desktop/termrc"}
      cmp stage/rc/bin/cpurc \
        ${root + "/xtask/fixtures/root/rc/launch-base/cpurc"}
      ${pkgs.gnugrep}/bin/grep -q 'fbcons' stage/rc/bin/termrc
      ${pkgs.gnugrep}/bin/grep -q 'exec rio' stage/rc/bin/termrc
      # The fixture's only `exec rc -i` is the guarded desktop_autologin
      # escape hatch; launch-base termrc's top-level shell tail must be absent
      # and the desktop session must end in `exec rio`.
      test "$(${pkgs.coreutils}/bin/tail -n 1 stage/rc/bin/termrc)" = "exec rio"
      if ${pkgs.gnugrep}/bin/grep -Eq '^exec rc -i$' stage/rc/bin/termrc; then
        echo "r9Image pin: desktop-base termrc has a top-level exec rc -i" >&2
        exit 1
      fi
      test -x stage/rc/bin/termrc
      test -x stage/rc/bin/cpurc
      test -x stage/rc/bin/r9-bootstrap
      test -f stage/adm/users
      test -x stage/${ai.objtype}/bin/r9-rebuild
      touch $out
    '';

  mkInstallerPin = { arch, kernelProfile, mode }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
        bootstrap = true;
        installerMode = mode;
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-installer-${mode}-${ai.nixArch}" {
      nativeBuildInputs = [
        pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.gnugrep pkgs.diffutils
      ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage
      test -f stage/cfg/r9/generations/gen-0000/installer.manifest
      ${pkgs.gnugrep}/bin/grep -qx 'R9INSTALLER01' \
        stage/cfg/r9/generations/gen-0000/installer.manifest
      ${pkgs.gnugrep}/bin/grep -qx 'mode=${mode}' \
        stage/cfg/r9/generations/gen-0000/installer.manifest
      ${pkgs.gnugrep}/bin/grep -Eq '^pkg_pubkey=[0-9a-f]{64}$' \
        stage/cfg/r9/generations/gen-0000/installer.manifest
      test -f stage/cfg/r9/generations/gen-0000/service.manifest
      ${pkgs.gnugrep}/bin/grep -q 'gen=0 .*nvram=ram-ephemeral .*unlock=ephemeral' \
        stage/cfg/r9/generations/gen-0000/service.manifest
      if ${pkgs.gnugrep}/bin/grep -Eq 'UNIT id=(cpusrv|exportfs|rio|beacon)' \
        stage/cfg/r9/generations/gen-0000/service.manifest; then
        echo "r9Image installer pin: gen-0000 carries a desktop/remote unit" >&2
        exit 1
      fi
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/inst
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/r9-rebuild
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/factotum
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ipconfig
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ip/ipconfig
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/rio
      test -x stage/cfg/r9/generations/gen-0000/sw/${ai.objtype}/bin/ls
      test -f stage/lib/font/ttf/HackNerdFontMono-Regular.ttf
      test -f stage/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf
      test -f stage/cfg/r9/generations/gen-0000/svc/installer.namespace
      test -f stage/cfg/r9/generations/gen-0000/svc/desktop.cfg
      ${pkgs.gnugrep}/bin/grep -q '^startupWindow=command=rc .* label=installer ' \
        stage/cfg/r9/generations/gen-0000/svc/desktop.cfg
      if ${pkgs.gnugrep}/bin/grep -Ev '^[[:space:]]*#' \
        stage/cfg/r9/generations/gen-0000/svc/installer.namespace \
        | ${pkgs.gnugrep}/bin/grep -Eq '#(I|l)'; then
        echo "r9Image installer pin: gen-0000 namespace has network binds" >&2
        exit 1
      fi
      test ! -e stage/cfg/r9/current
      test ! -e stage/cfg/r9/install-complete
      test ! -e stage/cfg/r9/generations/gen-0001
      ${pkgs.gnugrep}/bin/grep -q '"installerMode": "${mode}"' ${parts.image}/meta.json
      ${pkgs.gnugrep}/bin/grep -q '"installerGeneration": "gen-0000"' ${parts.image}/meta.json
      if [ ${if mode == "tiny" then "1" else "0"} = "1" ]; then
        test ! -e stage/cfg/r9/pkgs.idx
        test -z "$(${pkgs.findutils}/bin/find stage/cfg/r9/pkgs-store -type f -print -quit)"
      fi
      touch $out
    '';

  mkConfiguredInstallerPin = { arch, kernelProfile }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
        bootstrap = false;
        installerMode = "full";
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-configured-installer-${ai.nixArch}" {
      nativeBuildInputs = [
        pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.gnugrep pkgs.diffutils
      ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage
      test -f stage/cfg/r9/generations/gen-0000/installer.manifest
      test -f stage/cfg/r9/generations/gen-0000/service.manifest
      test -f stage/cfg/r9/generations/gen-0001/service.manifest
      ${pkgs.gnugrep}/bin/grep -qx gen-0001 stage/cfg/r9/current
      ${pkgs.gnugrep}/bin/grep -qx 'R9INSTALL01' stage/cfg/r9/install-complete
      ${pkgs.gnugrep}/bin/grep -qx 'gen-0001' stage/cfg/r9/install-complete
      test "$(${pkgs.coreutils}/bin/tail -n 1 stage/cfg/r9/install-complete)" = \
        "$(${pkgs.coreutils}/bin/cat stage/cfg/r9/generations/gen-0001/digest.blake3)"
      touch $out
    '';

  mkExtraFilesPin = { arch, kernelProfile }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
        extraFiles = {
          "cfg/r9/join.r9join" = root + "/gates/nix/r9pkgs-switch/join.r9join";
        };
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-extra-files-${ai.nixArch}" {
      nativeBuildInputs = [ pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.diffutils ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage
      cmp stage/cfg/r9/join.r9join \
        ${root + "/gates/nix/r9pkgs-switch/join.r9join"}
      test "$(${pkgs.coreutils}/bin/stat -c '%a' stage/cfg/r9/join.r9join)" = 644
      touch $out
    '';

  mkBootstrapPin = { arch, kernelProfile }:
    let
      args = {
        configuration = singleConfig;
        inherit arch kernelProfile;
        bootstrap = true;
      };
      parts = mkParts args;
      ai = parts.ai;
    in
    pkgs.runCommand "r9-image-pin-bootstrap-${ai.nixArch}" {
      nativeBuildInputs = [ pkgs.bash pkgs.coreutils pkgs.gnutar pkgs.gnugrep ];
    } ''
      set -euo pipefail
      mkdir stage
      ${pkgs.gnutar}/bin/tar -xpf ${parts.stage}/stage.tar -C stage
      test -f stage/cfg/r9/configuration.nix
      test -f stage/cfg/r9/pkgs.idx
      test ! -e stage/cfg/r9/current
      test ! -e stage/cfg/r9/generations/gen-0001
      test -s ${parts.image}/root.img
      ${pkgs.gnugrep}/bin/grep -q '"bootstrap": true' ${parts.image}/meta.json
      ${pkgs.gnugrep}/bin/grep -Eq \
        'mesh\.join\.rootCaPub = lib\.mkForce "[0-9a-f]{64}"' \
        stage/cfg/r9/configuration.nix
      touch $out
    '';

in
{
  __functor = _self: build;
  inherit build;

  pins = {
    singlePackageAarch64 =
      mkSinglePackagePin { arch = "aarch64"; kernelProfile = "virt"; };
    singlePackageX86_64 =
      mkSinglePackagePin { arch = "x86_64"; kernelProfile = "q35"; };
    bootstrapAarch64 =
      mkBootstrapPin { arch = "aarch64"; kernelProfile = "virt"; };
    extraFilesAarch64 =
      mkExtraFilesPin { arch = "aarch64"; kernelProfile = "virt"; };
    installerFullAarch64 =
      mkInstallerPin { arch = "aarch64"; kernelProfile = "virt"; mode = "full"; };
    installerTinyX86_64 =
      mkInstallerPin { arch = "x86_64"; kernelProfile = "q35"; mode = "tiny"; };
    configuredInstallerAarch64 =
      mkConfiguredInstallerPin { arch = "aarch64"; kernelProfile = "virt"; };
    desktopBaseTermrcAarch64 =
      mkDesktopTermrcPin { arch = "aarch64"; kernelProfile = "virtdesktop"; };
    # Expected to fail: exercises the build-time closure/blob assertion.
    missingBlobAarch64 = (mkParts {
      configuration = singleConfig;
      arch = "aarch64";
      kernelProfile = "virt";
      _faultDeleteBlob = true;
    }).image;
  };
}
