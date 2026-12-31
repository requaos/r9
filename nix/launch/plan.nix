# The launch plan: the one place a configuration and its venue become what a
# boot needs — the boot string, the boot artifact's inputs, the disks and
# QEMU's arguments (LB-3, wave-3-image-venue-launcher.md Task 2; extended in
# LB-4 Step 5 for multi-guest clusters over slirp-hostfwd, stream, vde, vmnet).
{ lib }:

let
  inherit (lib)
    optional optionals optionalString concatStringsSep filter length match
    splitString hasPrefix;
in

{ supply }:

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

  fileSeries = lib.removeSuffix ".nix" (baseNameOf file);
  wrapVenue = m:
    if builtins.isAttrs m && !(m ? config || m ? options || m ? imports)
    then { config = m; }
    else m;
  overrideModules =
    lib.mapAttrsToList (name: value: { config.${name} = lib.mkForce value; }) overrides;

  parseNodeSpec = n:
    if builtins.isPath n then
      { path = toString n; module = import n; }
    else if builtins.isString n then
      { path = n; module = import (builtins.toPath n); }
    else if builtins.isFunction n then
      { path = null; module = n; }
    else
      throw "r9-vm: node must be a path to a .nix module or a module function";

  evalNodePlan =
    { nodeSpec
    , venueModules
    , dirPlaceholder ? "@RUN_DIR@"
    , sockPlaceholder ? "@RUN_DIR@"
    , tagSuffix ? ""
    }:
    let
      node = r9.evalR9Node {
        module = nodeSpec.module;
        arch = if arch == null then hostArch else arch;
        extraModules = lib.optional (arch != null) { system.arch = lib.mkForce arch; };
      };
      c = node.config;

      v = (lib.evalModules {
        modules = [
          (import (supply.nixDir + "/launch/venue.nix"))
          { config.series = lib.mkDefault fileSeries; }
        ] ++ map wrapVenue venueModules ++ overrideModules;
      }).config;

      archName =
        if node.spec.arch == "aarch64" then "aarch64"
        else if node.spec.arch == "riscv64" then
          throw "r9-vm: riscv64/Orange Pi RV2 is bare-metal only; the QEMU launcher does not support it"
        else "x86_64";

      method = c.boot.root.method;
      isFossil = method == "fossil";
      indexDevice = c.boot.root.indexDevice;

      imageNeeded =
        isFossil
        && (v.rootImage == null || (v.rootInPlace && !builtins.pathExists (toString v.rootImage)));
      imageDrv =
        if !imageNeeded then null
        else if nodeSpec.path == null then
          throw "r9-vm: ${file} has an inline node module; the image builder needs a node module file (node = ./<name>.nix) when venue.rootImage is null"
        else if !(supply ? r9Image) then
          throw "r9-vm: the flake carries no r9Image output for ${supply.hostSystem}"
        else supply.r9Image ({
          configuration = nodeSpec.path;
          arch = archName;
          kernelProfile = c.boot.kernelProfile;
          bootstrap = v.imageBootstrap;
          baseManifest = v.baseManifest;
          sizeMiB = v.imageSizeMiB;
          budgetMiB = v.imageBudgetMiB;
          indexMiB = v.imageIndexMiB;
          extraConfigs = v.extraConfigs;
          extraFiles = v.extraFiles // lib.optionalAttrs (meshFixtures != "") {
            # builtins.path on a string returns a store-path string;
            # normalizeExtraFile stages an existing store path as a source.
            mesh = builtins.path { path = meshFixtures; name = "mesh-fixtures"; };
          };
        } // lib.optionalAttrs (v.installerMode != null) {
          installerMode = v.installerMode;
        });
      # r9-vm sets R9_VM_MESH_FIXTURES to the staged /mesh fixture tree when a
      # single-guest venue.domain is provisioned: the image is rebuilt with it
      # as extraFiles so the guest's root carries /mesh (impure: a run-time path).
      meshFixtures = builtins.getEnv "R9_VM_MESH_FIXTURES";
      imageRoot = if imageNeeded then "${imageDrv.outPath}/root.img" else null;
      imageIndex =
        if imageNeeded && indexDevice != null
        then "${imageDrv.outPath}/index.img"
        else null;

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

      bootargs =
        if indexDevice == null then "fossil!" + c.boot.root.device
        else "fossil!" + c.boot.root.device + "!" + indexDevice;
      serviceFlag = if c.boot.service == "terminal" then "-t" else "-c";
      bootstrapWords = "init=/rc/bin/r9-bootstrap ${serviceFlag} r9_config=${v.r9Config}";
      bootString = concatStringsSep " " (
        optionals isFossil [ "bootargs=${bootargs}" "fossilbudget=${toString c.boot.root.budgetMiB}" ]
        ++ optional v.bootstrap bootstrapWords
        ++ c.boot.kernelParams
        ++ v.kernelParams
        ++ extraKernelParams
        ++ optional (c.boot.debug.flags != [ ]) "debug=${concatStringsSep "," c.boot.debug.flags}"
      );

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
          dtbSource = "${kernelDir}/${if lib.hasInfix "gic-version=2" machine then kernelPkg.dtb2 else kernelPkg.dtb3}";
          inherit initrd;
          initrdAddress = "0x48000000";
          bootargs = bootString;
        };

      hasRootDisk = isFossil || v.rootImage != null || v.blankRootMiB != null;
      rootCopy =
        if isFossil && v.rootInPlace && v.rootImage != null then toString v.rootImage
        else "${dirPlaceholder}/root.img";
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
          else "${dirPlaceholder}/disk${toString i}.img";
        slot = 4 + i;
      }) (imageIndexDisk ++ v.disks);

      diskArgs = id: device: slot: img: [
        "-drive" "file=${img},format=raw,if=none,id=${id},cache=writeback"
        "-device" "${device},drive=${id},addr=0x${toString slot}"
      ];

      macSuffix = optionalString (v.netMac != null) ",mac=${v.netMac}";
      netArgs =
        if v.network == "none" then [ ]
        else if v.network == "user" then [
          "-netdev" "user,id=n0"
          "-device" "virtio-net-pci-non-transitional,netdev=n0${macSuffix}"
        ] else if v.network == "slirp-hostfwd" then [
          "-netdev" ("user,id=${v.netId}" + optionalString (v.netHostfwd != null) ",hostfwd=${v.netHostfwd}")
          "-device" "virtio-net-pci-non-transitional,netdev=${v.netId}${macSuffix}"
        ] else if v.network == "stream" then [
          "-netdev" "stream,id=${v.netId},server=${if v.netServer then "on" else "off"},addr.type=unix,addr.path=${sockPlaceholder}/mesh.sock"
          "-device" "virtio-net-pci-non-transitional,netdev=${v.netId}${macSuffix}"
        ] else if v.network == "vde" then [
          "-netdev" "vde,id=${v.netId},sock=${sockPlaceholder}/vde.ctl"
          "-device" "virtio-net-pci-non-transitional,netdev=${v.netId}${macSuffix}"
        ] else if v.network == "vmnet" then [
          "-netdev" "socket,id=${v.netId},fd=3"
          "-device" "virtio-net-pci-non-transitional,netdev=${v.netId}${macSuffix}"
        ] else throw "r9-vm: unknown network ${v.network}";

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

      qmpSock = "${sockPlaceholder}/qmp${tagSuffix}.sock";
      nameSuffix = if v.nodeTag != null then "-${v.nodeTag}" else tagSuffix;

      argv =
        [ (supply.qemu.${archName}) "-M" machine "-cpu" cpu "-smp" (toString v.smp) "-m" v.memory "-accel" v.accel ]
        ++ lib.optionals (archName == "x86_64" && firmware == "uefi") [ "-bios" (supply.ovmf or (throw "unreachable")) ]
        ++ (if archName == "x86_64" then
            [ "-cdrom" "${dirPlaceholder}/boot/boot.iso" ]
          else
            [ "-kernel" kernelElf "-dtb" "${dirPlaceholder}/virt-patched.dtb" "-device" "loader,file=${initrd},addr=0x48000000" ])
        ++ netArgs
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
        ++ [ "-qmp" "unix:${qmpSock},server=on,wait=off" ]
        ++ v.qemuArgs
        ++ [ "-name" "@RUN_TAG@${nameSuffix}" ];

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
        vmnet =
          if v.network != "vmnet" || lib.hasPrefix "aarch64-darwin" supply.hostSystem then null
          else "r9-vm: network vmnet is macOS-only (host is ${supply.hostSystem})";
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
        checks.vmnet
        checks.disks
      ];
    in
    if failed != [ ] then throw (concatStringsSep "\n" failed) else {
      inherit flakeSupply;
      plan = {
        multi = false;
        series = v.series;
        inherit archName firmware machine cpu initrd artifact argv;

        sysname = c.networking.sysname;
        kernelProfile = c.boot.kernelProfile;
        rootMethod = method;
        initrdProfile = c.boot.initrd.profile;
        inherit bootString;
        bootStringPairs = pairs;
        bootStringBytes = lib.stringLength bootString;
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

        inherit (v) boots stageTimeout passMarker matchMax;
        domain = v.domain;
        wrapVmnet = v.network == "vmnet";
        nodeEnv = v.env;
        captureName = v.captureName;
        driverPath = if v.driver == null then null else toString v.driver;
        gateOut = "target/gates/${v.series}";
        qmp = qmpSock;
        require = v.require ++ require;
        gpu = v.gpu;
        display = display;

        build = map (p: p.attr) flakeSupply;
        buildPaths = map (p: p.package) flakeSupply;
      };
    };

  dedupBy = keyFn: items:
    lib.foldl'
      (acc: item: if lib.any (x: keyFn x == keyFn item) acc then acc else acc ++ [ item ])
      [ ] items;

  loaded = import file;

in
if builtins.isAttrs loaded && loaded ? nodes then
  let
    clusterVenueModule = loaded.venue or { };
    cluster = loaded.cluster or { };
    link = cluster.link or "stream";
    cv = (lib.evalModules {
      modules = [
        (import (supply.nixDir + "/launch/venue.nix"))
        (wrapVenue clusterVenueModule)
        { config.series = lib.mkDefault fileSeries; }
      ] ++ overrideModules;
    }).config;

    nodeResults = map (entry:
      let
        name = entry.name;
        spec = parseNodeSpec entry.node;
        nodeDir = "@RUN_DIR@/nodes/${name}";
        evaled = evalNodePlan {
          nodeSpec = spec;
          venueModules = [
            clusterVenueModule
            {
              series = lib.mkDefault fileSeries;
              network = lib.mkDefault link;
              captureName = lib.mkDefault "node-${name}.log";
              nodeTag = lib.mkDefault name;
            }
            (entry.venue or { })
          ];
          dirPlaceholder = nodeDir;
          sockPlaceholder = "@SOCK_DIR@";
          tagSuffix = "-${name}";
        };
      in {
        inherit name;
        background = entry.background or false;
        readyFile = entry.readyFile or null;
        readyGrep = entry.readyGrep or null;
        readyTimeout = entry.readyTimeout or 600;
        parallelGroup = entry.parallelGroup or null;
        captureName = evaled.plan.captureName;
        inherit (evaled) flakeSupply plan;
      }) loaded.nodes;

    domainCfg = cluster.domain or { enable = false; };
    domainEnabled = domainCfg.enable or false;

    allSupply = dedupBy (p: p.attr) (
      lib.concatMap (n: n.flakeSupply) nodeResults
      ++ lib.optional domainEnabled supply.domctl
      ++ lib.optional domainEnabled supply.meshsetup
    );
    allImages = dedupBy (img: img.drv) (
      filter (img: img != null) (map (n: n.plan.image) nodeResults)
    );
  in
  if loaded.nodes == [ ] then
    throw "r9-vm: ${file}: multi-guest nodes list is empty"
  else {
    multi = true;
    series = cv.series;
    gateOut = "target/gates/${cv.series}";
    passMarker = cv.passMarker;
    passMarkerRefused = cluster.passMarkerRefused or null;
    inherit link;
    accel = cv.accel;
    domctl = if domainEnabled then "${supply.domctl.package}/bin/domctl" else null;
    meshsetup =
      if domainEnabled then "${supply.meshsetup.package}/bin/meshsetup" else null;
    domain = if domainEnabled then domainCfg else null;
    relayTag = cluster.relayTag or null;
    postChecks = cluster.postChecks or [ ];
    nodes = map (n: {
      inherit (n) name background readyFile readyGrep readyTimeout parallelGroup captureName plan;
    }) nodeResults;
    build = map (p: p.attr) allSupply;
    buildPaths = map (p: p.package) allSupply;
    images = allImages;
  }
else
  let
    nodeSpec =
      if builtins.isFunction loaded then
        { module = loaded; path = file; }
      else if builtins.isAttrs loaded && loaded ? node then
        parseNodeSpec loaded.node
      else
        throw "r9-vm: ${file} is neither a node module (a function of config, lib and pkgs) nor an attrset with a node or nodes";
    venueModule =
      if builtins.isFunction loaded then { } else loaded.venue or { };
  in
  (evalNodePlan {
    inherit nodeSpec;
    venueModules = [ venueModule ];
  }).plan
