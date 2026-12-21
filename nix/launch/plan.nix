# The launch plan: the one place a configuration and its venue become what a
# boot needs — the boot string, the boot artifact's inputs, the disks and
# QEMU's arguments (LB-3, wave-3-image-venue-launcher.md Task 2).
#
# r9-vm evaluates it on the host and prints it as JSON; the launcher's script
# writes it into the run directory and the prelude spawns from it.  Nothing
# else composes a QEMU line.
#
# What is asserted here is asserted before QEMU runs.  A boot string over the
# kernel's caps is refused at first boot, loudly (x86_64's mb2.rs and
# aarch64's bootconf.rs, both `MAX_CMDLINE` 256 and `MAX_BOOTCONF_PAIRS` 32),
# so it is counted here with the kernel's own rules (aarch64's
# `parse_bootconf_pairs`): whitespace-separated tokens; one with an = opens a
# pair, split at its FIRST =; one without continues the pair before it, and
# is an error when there is none.
{ lib }:

let
  inherit (lib)
    optional optionals optionalString concatStringsSep filter length match
    splitString hasPrefix;
in

{ supply }:

# supply, from the flake (nix/launch/vm.nix writes it into the plan's entry):
# nixDir, hostSystem, qemu (by architecture), isoBuilder (a package, and its
# bin, or null), ovmf, kernels (by architecture, by profile: a package, elf,
# and the two DTBs on aarch64), initrds (by architecture: a package).  A
# package is { attr, package }: the attribute the launcher builds it by, and
# its store path as a string, unbuilt.  The plan's `build` and `buildPaths`
# name the ones it used; the launcher builds those and nothing else.
{ file
, arch ? null
, overrides ? { }
, extraKernelParams ? [ ]
, require ? [ ]
}:

let
  r9 = import (supply.nixDir + "/lib/eval-r9-fleet.nix") { inherit lib; };

  hostArch =
    if hasPrefix "aarch64-" supply.hostSystem then "aarch64" else "x86_64";

  # A gate file is a node module alone, or { node = <node module>; venue =
  # <these options>; }. The node may be a module function or a path to a
  # module file; the image builder needs the file.
  loaded = import file;
  nodeSpec =
    if builtins.isFunction loaded then
      { module = loaded; path = file; }
    else if builtins.isAttrs loaded && loaded ? node then
      let n = loaded.node; in
      if builtins.isPath n then
        { path = toString n; module = import n; }
      else if builtins.isString n then
        { path = n; module = import (builtins.toPath n); }
      else
        { path = null; module = n; }
    else
      throw "r9-vm: ${file} is neither a node module (a function of config, lib and pkgs) nor an attrset with a node";
  nodeModule = nodeSpec.module;
  venueModule =
    if builtins.isFunction loaded then { } else loaded.venue or { };

  # --arch forces system.arch; without it the configuration's own stands, and
  # a configuration that leaves it gets the build host's.
  node = r9.evalR9Node {
    module = nodeModule;
    arch = if arch == null then hostArch else arch;
    extraModules = lib.optional (arch != null) { system.arch = lib.mkForce arch; };
  };
  c = node.config;

  # A series is named by its venue; a node module alone, by its file.
  fileSeries = lib.removeSuffix ".nix" (baseNameOf file);
  v = (lib.evalModules {
    modules = [
      (import (supply.nixDir + "/launch/venue.nix"))
      venueModule
      { series = lib.mkDefault fileSeries; }
    ] ++ lib.mapAttrsToList (name: value: { ${name} = lib.mkForce value; }) overrides;
  }).config;

  archName = if node.spec.arch == "aarch64" then "aarch64" else "x86_64";

  imageNeeded =
    isFossil
    && (v.rootImage == null || (v.rootInPlace && !builtins.pathExists (toString v.rootImage)));
  imageDrv =
    if !imageNeeded then null
    else if nodeSpec.path == null then
      throw "r9-vm: ${file} has an inline node module; the image builder needs a node module file (node = ./<name>.nix) when venue.rootImage is null"
    else if !(supply ? r9Image) then
      throw "r9-vm: the flake carries no r9Image output for ${supply.hostSystem}"
    else supply.r9Image {
      configuration = nodeSpec.path;
      arch = archName;
      kernelProfile = c.boot.kernelProfile;
      bootstrap = v.imageBootstrap;
      baseManifest = v.baseManifest;
      sizeMiB = v.imageSizeMiB;
      budgetMiB = v.imageBudgetMiB;
      indexMiB = v.imageIndexMiB;
      extraConfigs = v.extraConfigs;
      extraFiles = v.extraFiles;
    };
  imageRoot = if imageNeeded then "${imageDrv.outPath}/root.img" else null;
  imageIndex =
    if imageNeeded && indexDevice != null
    then "${imageDrv.outPath}/index.img"
    else null;

  # The profile's package is the flake's, by the profile's name; its files
  # are the profile's.  The venue's own kernel package is a directory laid
  # out as the profile's, built by the launcher's caller and not by it.
  kernelPkg =
    if supply.kernels.${archName} ? ${c.boot.kernelProfile}
    then supply.kernels.${archName}.${c.boot.kernelProfile}
    else throw "r9-vm: boot.kernelProfile \"${c.boot.kernelProfile}\" names no kernel package for ${archName} (the profiles are: ${concatStringsSep ", " (lib.attrNames supply.kernels.${archName})})";
  kernelDir = if v.kernelPackage == null then kernelPkg.package else toString v.kernelPackage;
  kernelElf = "${kernelDir}/${kernelPkg.elf}";

  useInstallInitrd = !isFossil && c.boot.initrd.profile == "install";
  initrdSupply =
    if useInstallInitrd then supply.installInitrds.${archName}
    else supply.initrds.${archName};
  initrdFile = if useInstallInitrd then "install.paq" else "boot-fossil.paq";
  initrd =
    if v.initrd != null then toString v.initrd
    else initrdSupply.package + "/" + initrdFile;

  firmware =
    if v.firmware != null then v.firmware else c.boot.loader.firmware;

  machine =
    if v.machine != null then v.machine
    else if archName == "x86_64" then "q35"
    else if v.accel == "tcg" then "virt,gic-version=2"
    else "virt,gic-version=3";
  cpu =
    if v.cpu != null then v.cpu
    else if v.accel == "tcg" then (if archName == "x86_64" then "qemu64" else "cortex-a72")
    else "host";

  # --- the boot string ---
  method = c.boot.root.method;
  isFossil = method == "fossil";
  # The device as the kernel's own fragment spells it (r9-rebuild's
  # plan9_ini_fragment): the index follows the device after a !.
  indexDevice = c.boot.root.indexDevice;
  bootargs =
    if indexDevice == null then "fossil!" + c.boot.root.device
    else "fossil!" + c.boot.root.device + "!" + indexDevice;
  serviceFlag = if c.boot.service == "terminal" then "-t" else "-c";
  # The bootstrap's words: the boot string names it where it names init, with
  # init's service flag and the configuration it installs from.
  bootstrapWords = "init=/rc/bin/r9-bootstrap ${serviceFlag} r9_config=${v.r9Config}";
  bootString = concatStringsSep " " (
    optionals isFossil [ "bootargs=${bootargs}" "fossilbudget=${toString c.boot.root.budgetMiB}" ]
    ++ optional v.bootstrap bootstrapWords
    ++ c.boot.kernelParams
    ++ v.kernelParams
    ++ extraKernelParams
    ++ optional (c.boot.debug.flags != [ ]) "debug=${concatStringsSep "," c.boot.debug.flags}"
  );

  # The kernel's token rules, counted here.
  words = filter (w: w != "") (splitString " " bootString);
  hasEq = w: match ".*=.*" w != null;
  opensPair = w: match "[^=]+=.*" w != null;
  pairs = length (filter hasEq words);
  firstWord = if words == [ ] then "" else lib.head words;
  bootStringError =
    if lib.stringLength bootString > 256 then
      "r9-vm: the boot string is ${toString (lib.stringLength bootString)} bytes; the kernel's cap is 256: \"${bootString}\""
    else if words != [ ] && !(hasEq firstWord) then
      "r9-vm: the boot string opens with a token that continues no pair: \"${bootString}\""
    else if lib.any (w: hasEq w && !(opensPair w)) words then
      "r9-vm: a token of the boot string opens with =: \"${bootString}\""
    else if pairs > 32 then
      "r9-vm: the boot string carries ${toString pairs} pairs; the kernel's cap is 32: \"${bootString}\""
    else null;

  # --- the artifact the firmware loads ---
  artifact =
    if archName == "x86_64" then {
      kind = "iso";
      builder = "${supply.isoBuilder.package}/${supply.isoBuilder.bin}";
      kernel = kernelElf;
      inherit initrd;
      efi = firmware == "uefi";
      ovmf = if firmware == "uefi" then supply.ovmf or null else null;
      append = bootString;
    } else {
      kind = "dtb";
      kernel = kernelElf;
      # The gic version is the machine's.
      dtbSource = "${kernelDir}/${if lib.hasInfix "gic-version=2" machine then kernelPkg.dtb2 else kernelPkg.dtb3}";
      inherit initrd;
      initrdAddress = "0x48000000";
      bootargs = bootString;
    };

  # --- the disks ---
  # Every disk is a file in the run directory: a fresh copy of its image each
  # boot, or one copy a run shares when the venue says the boot writes it.
  # The plan names the run directory and the run tag by place-holders
  # (@RUN_DIR@, @RUN_TAG@): it is a function of the configuration, the venue
  # and the environment alone, and the launcher fills them in per run.
  hasRootDisk = isFossil || v.rootImage != null || v.blankRootMiB != null;
  rootCopy =
    if isFossil && v.rootInPlace && v.rootImage != null then toString v.rootImage
    else "@RUN_DIR@/root.img";
  imageIndexDisk = lib.optional (imageNeeded && indexDevice != null) {
    image = imageIndex;
    size = null;
    device = "virtio-blk-pci-non-transitional";
    persist = v.persistRoot;
    inPlace = false;
  };
  dataDisks = lib.imap0 (i: disk: rec {
    inherit (disk) persist device size inPlace;
    image = if disk.image == null then null else toString disk.image;
    copy =
      if disk.inPlace && disk.image != null then toString disk.image
      else "@RUN_DIR@/disk${toString i}.img";
    slot = 4 + i;
  }) (imageIndexDisk ++ v.disks);

  diskArgs = id: device: slot: file: [
    "-drive" "file=${file},format=raw,if=none,id=${id},cache=writeback"
    "-device" "${device},drive=${id},addr=0x${toString slot}"
  ];

  # --- the machine ---
  display =
    if v.gpu != "none" && v.gpuDisplay != null then v.gpuDisplay
    else v.display;
  displayArgs =
    if display == "none" then [ "-nographic" ]
    else [ "-display" display "-serial" "mon:stdio" ];
  gpuDevice =
    if v.gpu == "none" then null
    else if v.gpu == "2d" then "virtio-gpu-pci,xres=${toString v.gpuXres},yres=${toString v.gpuYres}"
    else "virtio-gpu-gl-pci,blob=true${optionalString (v.gpu == "venus") ",venus=true"},hostmem=${v.gpuHostmem},xres=${toString v.gpuXres},yres=${toString v.gpuYres}";

  argv =
    [ (supply.qemu.${archName}) "-M" machine "-cpu" cpu "-smp" (toString v.smp) "-m" v.memory "-accel" v.accel ]
    ++ lib.optionals (archName == "x86_64" && firmware == "uefi") [ "-bios" (supply.ovmf or (throw "unreachable")) ]
    ++ (if archName == "x86_64" then
        [ "-cdrom" "@RUN_DIR@/boot/boot.iso" ]
      else
        [ "-kernel" kernelElf "-dtb" "@RUN_DIR@/virt-patched.dtb" "-device" "loader,file=${initrd},addr=0x48000000" ])
    ++ lib.optionals (v.network == "user") [
      "-netdev" "user,id=n0"
      "-device" "virtio-net-pci-non-transitional,netdev=n0"
    ]
    ++ lib.optionals hasRootDisk (diskArgs "sd0" "virtio-blk-pci-non-transitional" 3 rootCopy)
    ++ lib.concatMap (d: diskArgs "sd${toString (d.slot - 3)}" d.device d.slot d.copy) dataDisks
    ++ displayArgs
    ++ lib.optionals (gpuDevice != null) [ "-device" gpuDevice ]
    ++ lib.optionals v.input [
      "-device" "virtio-keyboard-pci,disable-legacy=on"
      "-device" "virtio-tablet-pci,disable-legacy=on"
    ]
    ++ lib.optionals v.sound [
      "-audiodev" "${v.audioBackend},id=snd0"
      "-device" "virtio-sound-pci,audiodev=snd0,disable-legacy=on"
    ]
    ++ [ "-qmp" "unix:@RUN_DIR@/qmp.sock,server=on,wait=off" ]
    ++ v.qemuArgs
    ++ [ "-name" "@RUN_TAG@" ];

  # What the plan takes from the flake's supply, for the launcher to build
  # before anything boots: the kernel and the initrd (unless the venue names
  # its own), and the ISO builder where the architecture boots from an ISO.
  flakeSupply = lib.optional (v.kernelPackage == null) kernelPkg
    ++ lib.optional (v.initrd == null) initrdSupply
    ++ lib.optional (archName == "x86_64") supply.isoBuilder;

  checks = {
    firmware =
      if (archName == "x86_64" && (firmware == "bios" || firmware == "uefi")) || (archName == "aarch64" && firmware == "virt") then null
      else "r9-vm: ${archName} does not boot with firmware \"${firmware}\" (boot.loader.firmware says ${c.boot.loader.firmware}; the venue's firmware overrides it)";
    rootMethod =
      if method == "fossil" || method == "paqfs" then null
      else "r9-vm: boot.root.method \"${method}\" is not a root the launcher boots";
    rootDevice =
      if !isFossil || c.boot.root.device != null then null
      else "r9-vm: boot.root.method is fossil and boot.root.device is null";
    rootInPlace =
      if !v.rootInPlace || v.rootImage != null then null
      else "r9-vm: venue.rootInPlace needs venue.rootImage";
    audioBackend =
      if !v.sound
        || (v.audioBackend != ""
          && !(lib.hasInfix " " v.audioBackend)
          && !(lib.hasInfix "\t" v.audioBackend)
          && !(lib.hasInfix "\n" v.audioBackend)) then null
      else "r9-vm: venue.audioBackend \"${v.audioBackend}\" is empty or carries whitespace";
    kernelParams = lib.findFirst (p: !(opensPair p)) null (c.boot.kernelParams ++ v.kernelParams ++ extraKernelParams);
    accelerator =
      if (v.accel == "kvm" && lib.hasPrefix "x86_64-linux" supply.hostSystem)
        || (v.accel == "hvf" && lib.hasPrefix "aarch64-darwin" supply.hostSystem)
        || v.accel == "tcg" then null
      else "r9-vm: accel ${v.accel} does not run on ${supply.hostSystem}";
    isoBuilder =
      if archName != "x86_64" || (supply.isoBuilder or null) != null then null
      else "r9-vm: ${supply.hostSystem} carries no ISO builder, and ${archName} boots from an ISO";
    ovmf =
      if firmware != "uefi" || (supply.ovmf or null) != null then null
      else "r9-vm: ${supply.hostSystem} carries no OVMF, and firmware uefi boots through it";
    disks =
      let
        bad = lib.findFirst (d: (d.image == null && d.size == null) || (d.inPlace && d.image == null)) null dataDisks;
      in
      if bad == null then null
      else if bad.inPlace && bad.image == null then "r9-vm: disk at slot ${toString bad.slot} sets inPlace without image"
      else "r9-vm: disk at slot ${toString bad.slot} must set image or size";
  };
  failed = filter (e: e != null) [
    bootStringError
    checks.firmware
    checks.rootMethod
    checks.rootDevice
    checks.rootInPlace
    checks.audioBackend
    (if checks.kernelParams != null then "r9-vm: a kernel parameter carries no = (each opens a pair): \"${checks.kernelParams}\"" else null)
    checks.accelerator
    checks.isoBuilder
    checks.ovmf
    checks.disks
  ];

in
if failed != [ ] then throw (concatStringsSep "\n" failed) else {
  series = v.series;
  inherit archName firmware machine cpu initrd artifact argv;

  sysname = c.networking.sysname;
  kernelProfile = c.boot.kernelProfile;
  rootMethod = method;
  initrdProfile = c.boot.initrd.profile;
  inherit bootString;
  bootStringPairs = pairs;
  bootStringBytes = lib.stringLength bootString;
  # The boot string names the bootstrap: the prelude waits for the
  # activation's line.
  bootstrap = v.bootstrap;

  rootImage =
    if v.rootImage != null then toString v.rootImage
    else if isFossil then imageRoot
    else null;
  blankRootMiB = v.blankRootMiB;
  stage2 = if v.stage2 == null then null else toString v.stage2;
  image =
    if imageNeeded then {
      drv = imageDrv.drvPath;
      out = imageDrv.outPath;
    } else null;
  inherit rootCopy;
  inherit (v) persistRoot rootInPlace;
  disks = dataDisks;

  inherit (v) boots stageTimeout passMarker;
  # The series' tail, as the prelude sources it (null: no tail).
  driverPath = if v.driver == null then null else toString v.driver;
  # Where the run directory and the captures go, under the checkout.
  gateOut = "target/gates/${v.series}";
  qmp = "@RUN_DIR@/qmp.sock";
  require = v.require ++ require;
  gpu = v.gpu;
  display = display;

  # `build` names by attribute and `buildPaths` by store path the packages
  # the launcher builds before anything boots (flakeSupply): the first is
  # what is built, the second what must come out.
  build = map (p: p.attr) flakeSupply;
  buildPaths = map (p: p.package) flakeSupply;
}
