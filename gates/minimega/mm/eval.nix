# gates/minimega/mm/eval.nix — rendered-plan evaluator for minimega experiments.
#
# Signature:
#   { lib, flake, hostSystem, experimentId, arch,
#     runIdTemplate ? "{runId}", namespaceTemplate ? "mm-{runId}",
#     topology ? null }: <plan attrset>
#
# The returned attrset is the JSON-compatible minimega.rendered-plan.v1
# document (strictly matching gates/minimega/schema/rendered-plan.schema.json).
# Every node is evaluated through the existing LaunchPlan backend
# (nix/launch/plan.nix), which in turn calls r9Image (nix/launch/image.nix)
# for its Fossil root image.  The node image arguments are deliberately the
# same defaults the integration flake packages use:
#
#   flake.r9Image.${hostSystem} {
#     configuration = gates/minimega/images/nodes/<node>.nix;
#     arch = "<aarch64|x86_64>";
#     kernelProfile = "<virtmm|q35mm>";
#   }
#
# (baseManifest = null, sizeMiB = 1024, budgetMiB = 128, indexMiB = 8,
# bootstrap = false, extraConfigs = {}, extraFiles = {}.)
#
# Supply assumptions (integration flake contracts):
#   flake.r9Image.${hostSystem}
#   flake.packages.${hostSystem}.kernel-virt-minimega  (aarch64, kernel-virt.elf)
#   flake.packages.${hostSystem}.kernel-x64-minimega   (x86_64, kernel-x64.elf)
#   flake.packages.${hostSystem}.initrd-fossil-a64
#   flake.packages.${hostSystem}.initrd-fossil-x64
#   flake.packages.x86_64-linux.iso-builder            (x86_64 ISO artifact)
{ lib, flake, hostSystem, experimentId, arch
, runIdTemplate ? "{runId}"
, namespaceTemplate ? "mm-{runId}"
, topology ? null
}:

let
  registry = import ../registry.nix;
  suites = import ../suites.nix; # loaded alongside the registry for callers/tests

  fail = msg: throw "minimega eval (${experimentId}/${arch}): ${msg}";

  experimentMatches = builtins.filter (e: e.id == experimentId) registry.experiments;
  experiment =
    if experimentMatches == [ ] then fail "unknown experimentId '${experimentId}'"
    else builtins.head experimentMatches;

  archOk =
    if !(builtins.elem arch [ "aarch64" "x86_64" ]) then
      fail "unsupported arch '${arch}' (want aarch64 or x86_64)"
    else if !(builtins.elem arch (experiment.architectures or [ ])) then
      fail "experiment '${experimentId}' does not list architecture '${arch}'"
    else arch;

  topologyModules = {
    "mesh-13" = import ../topologies/mesh-13.nix;
    "mesh-12" = import ../topologies/mesh-12.nix;
    "relay-4" = import ../topologies/relay-4.nix;
  };
  mesh13 = topologyModules."mesh-13";

  knownTopologies = [ "single" "mesh-13" "mesh-12" "relay-4" ];
  topologyName = if topology != null then topology else experiment.topology;
  topologyData =
    if topologyName == "single" then null
    else if builtins.elem topologyName knownTopologies then topologyModules.${topologyName}
    else fail "unknown topology '${topologyName}'";

  declaredRequired = experiment.requiredNodes or [ ];
  requiredNonempty =
    if declaredRequired == [ ] then fail "experiment has empty requiredNodes"
    else declaredRequired;
  requiredCanonical =
    if !(builtins.all (n: builtins.elem n registry.canonicalNodes) requiredNonempty) then
      fail "requiredNodes contains a node outside canonicalNodes"
    else requiredNonempty;

  topologyHasNode = n:
    if topologyName == "single" then builtins.hasAttr n mesh13.nodes
    else builtins.hasAttr n topologyData.nodes;

  requiredNodes =
    if topologyName == "single" then
      if builtins.length requiredCanonical != 1 then
        fail "topology 'single' requires exactly one required node"
      else if !(topologyHasNode (builtins.head requiredCanonical)) then
        fail "node '${builtins.head requiredCanonical}' is not a known node"
      else requiredCanonical
    else if builtins.all topologyHasNode requiredCanonical then requiredCanonical
    else if topologyName == "mesh-12" then
      let
        filtered = builtins.filter topologyHasNode requiredCanonical;
      in
      if filtered == [ ] then
        fail "no requiredNodes remain in topology 'mesh-12'"
      else filtered
    else fail "requiredNodes is not a subset of topology '${topologyName}'";

  requiredFinal =
    if requiredNodes == [ ] then fail "requiredNodes is empty after topology selection"
    else requiredNodes;

  nodeSpecFor = name:
    if topologyName == "single" then
      let
        base = mesh13.nodes.${name} or (fail "node '${name}' is not a canonical mesh node");
      in
      base // {
        role = "control";
        imageRole = "minimega-control";
        networks = [ ];
      }
    else
      topologyData.nodes.${name} or (fail "node '${name}' is not in topology '${topologyName}'");

  registryProfiles = experiment.topologyProfiles or [ ];
  registryProfilesChecked =
    if registryProfiles == [ ] || !(builtins.all (p: builtins.elem p knownTopologies) registryProfiles) then
      fail "experiment has invalid topologyProfiles"
    else registryProfiles;
  topologyProfilesOut = lib.unique (registryProfilesChecked ++ [ topologyName ]);

  runToken =
    if runIdTemplate == null || runIdTemplate == "" then "{runId}"
    else runIdTemplate;
  diskTemplateFor = name: "disks/${runToken}/${name}/root.img";

  namespaceOk =
    if !(lib.hasInfix "{runId}" namespaceTemplate) then
      fail "namespaceTemplate must contain {runId}: '${namespaceTemplate}'"
    else if namespaceTemplate == "default" || namespaceTemplate == "global" then
      fail "namespaceTemplate must not be the default or global namespace"
    else if builtins.match "[A-Za-z0-9._/{}-]*" namespaceTemplate == null then
      fail "namespaceTemplate carries unsupported characters: '${namespaceTemplate}'"
    else namespaceTemplate;

  diskTemplateOkFor = name:
    let template = diskTemplateFor name;
    in if !(lib.hasInfix "{runId}" template) || !(lib.hasInfix name template) then
      fail "disk path template must contain {runId} and node '${name}': '${template}'"
    else template;

  profile = if arch == "aarch64" then "virtmm" else "q35mm";

  packages =
    if flake ? packages && builtins.hasAttr hostSystem flake.packages then flake.packages.${hostSystem}
    else fail "flake.packages.${hostSystem} is missing";
  requirePackage = name:
    if builtins.hasAttr name packages then packages.${name}
    else fail "flake.packages.${hostSystem}.${name} is required";

  kernel =
    if arch == "aarch64" then {
      attr = "kernel-virt-minimega";
      package = (requirePackage "kernel-virt-minimega").outPath;
      elf = "kernel-virt.elf";
      dtb2 = "aarch64/lib/virt-gicv2.dtb";
      dtb3 = "aarch64/lib/virt-gicv3.dtb";
    } else {
      attr = "kernel-x64-minimega";
      package = (requirePackage "kernel-x64-minimega").outPath;
      elf = "kernel-x64.elf";
    };

  initrd =
    if arch == "aarch64" then {
      attr = "initrd-fossil-a64";
      package = (requirePackage "initrd-fossil-a64").outPath;
    } else {
      attr = "initrd-fossil-x64";
      package = (requirePackage "initrd-fossil-x64").outPath;
    };

  isoBuilder =
    let
      x86pkgs =
        if flake ? packages && builtins.hasAttr "x86_64-linux" flake.packages then
          flake.packages."x86_64-linux"
        else fail "flake.packages.x86_64-linux is required for x86_64 plans";
    in
    if builtins.hasAttr "iso-builder" x86pkgs then {
      attr = "iso-builder";
      package = x86pkgs."iso-builder".outPath;
      bin = "bin/r9-iso-builder";
    } else fail "flake.packages.x86_64-linux.iso-builder is required for x86_64 plans";

  accel =
    if lib.hasPrefix "x86_64-linux" hostSystem then "kvm"
    else if lib.hasPrefix "aarch64-darwin" hostSystem then "hvf"
    else "tcg";

  planModule = import ../../../nix/launch/plan.nix { inherit lib; };
  nixDir = ../../../nix;
  nodeDir = ../images/nodes;
  nodePath = name:
    let p = "${toString nodeDir}/${name}.nix";
    in if builtins.pathExists p then builtins.toPath p
       else fail "missing node module ${p}";

  supply = {
    inherit nixDir hostSystem;
    r9Image =
      if flake ? r9Image && builtins.hasAttr hostSystem flake.r9Image then
        flake.r9Image.${hostSystem}
      else fail "flake.r9Image.${hostSystem} is missing";
    qemu = {
      aarch64 = "/usr/bin/qemu-system-aarch64";
      x86_64 = "/usr/bin/qemu-system-x86_64";
    };
    kernels =
      if arch == "aarch64" then { aarch64 = { virtmm = kernel; }; }
      else { x86_64 = { q35mm = kernel; }; };
    initrds =
      if arch == "aarch64" then { aarch64 = initrd; }
      else { x86_64 = initrd; };
  } // lib.optionalAttrs (arch == "x86_64") { isoBuilder = isoBuilder; };
  planFn = planModule { inherit supply; };

  nodePlan = name:
    let
      node = nodeSpecFor name;
      file = nodePath name;
      p = planFn {
        inherit file arch;
        overrides = {
          network = "none";
          accel = accel;
          smp = node.vcpus;
          memory = "${toString node.memoryMiB}M";
        };
      };
      argv = p.argv or (fail "node ${name}: plan has no argv");
      argAfter = flag:
        let
          go = xs:
            if xs == [ ] then fail "node ${name}: plan argv lacks ${flag}"
            else if builtins.head xs == flag then
              if builtins.length xs < 2 then fail "node ${name}: plan argv lacks value after ${flag}"
              else builtins.elemAt xs 1
            else go (builtins.tail xs);
        in go argv;
      memRaw = argAfter "-m";
      smpRaw = argAfter "-smp";
      memMatch = builtins.match "([0-9]+)([KMG]?)" memRaw;
      memoryMiB =
        if memMatch == null then fail "node ${name}: cannot parse memory '${memRaw}'"
        else
          let
            n = lib.toInt (builtins.elemAt memMatch 0);
            unit = builtins.elemAt memMatch 1;
          in
          if unit == "M" || unit == "" then n
          else if unit == "G" then n * 1024
          else if unit == "K" then n / 1024
          else fail "node ${name}: unsupported memory unit '${unit}'";
      smpMatch = builtins.match "([0-9]+).*" smpRaw;
      vcpus =
        if smpMatch == null then fail "node ${name}: cannot parse smp '${smpRaw}'"
        else lib.toInt (builtins.head smpMatch);
      image = p.rootImage or null;
      imageChecked =
        if image == null then fail "node ${name}: plan produced no root image" else image;
      kernelPath = p.artifact.kernel;
      initrdPath = p.artifact.initrd;
      bootString = p.bootString or "";
      bootStringChecked =
        if bootString == "" then "" else bootString;
      networks =
        if topologyName == "single" then [ ]
        else map (netName:
          let
            net = topologyData.networks.${netName}
              or (fail "topology '${topologyName}' node '${name}' names unknown network '${netName}'");
          in
          if net.vlanId < 1 || net.vlanId > 4094 then
            fail "topology '${topologyName}' network '${netName}' VLAN ${toString net.vlanId} outside 1..4094"
          else { inherit (net) vlanId role; }
        ) node.networks;
    in {
      inherit name;
      role = if topologyName == "single" then "control" else node.role;
      inherit arch;
      image = imageChecked;
      kernel = kernelPath;
      initrd = initrdPath;
      bootString = bootStringChecked;
      inherit memoryMiB vcpus;
      disks = [{
        pathTemplate = diskTemplateOkFor name;
        sizeMiB = 1024;
        writable = true;
        unique = true;
        role = "root";
      }];
      inherit networks;
      backchannel = {
        kind = "native-ron-gob";
        virtioPortName = "cc";
        required = true;
      };
    };

  nodes = map nodePlan requiredFinal;

  capabilities = lib.unique (experiment.capabilities or [ ]);
  capabilitiesChecked =
    if capabilities == [ ] then fail "experiment has no capabilities" else capabilities;
  capabilitiesSorted = lib.sort (a: b: a < b) capabilitiesChecked;

  imageRoles = lib.unique (experiment.images or [ ]);
  imagesChecked =
    if imageRoles == [ ] then fail "experiment has no image roles" else imageRoles;
  images = map (role:
    if !(builtins.hasAttr role registry.imageRoles) then
      fail "unknown imageRole '${role}'"
    else {
      inherit role;
      name = role;
      inherit arch;
      kernel = "${kernel.package}/${kernel.elf}";
      initrd = "${initrd.package}/boot-fossil.paq";
    }) imagesChecked;

in
{
  schemaVersion = "minimega.rendered-plan.v1";
  inherit experimentId;
  arch = archOk;
  topology = topologyName;
  topologyProfiles = topologyProfilesOut;
  namespaceTemplate = namespaceOk;
  renderPath = "topology.mm";
  nodes = builtins.seq namespaceOk nodes;
  teardown = {
    namespaceScopedOnly = true;
    globalClearAllowed = false;
    cleanupCommands = [ "clear namespace {namespace}" ];
  };
  capabilitiesRequired = capabilitiesSorted;
  capabilitiesProfile = {
    name = "native-${arch}";
    capabilities = capabilitiesSorted;
  };
  inherit images;
} // (if experimentId == "perm.pair-share" then {
  pairShare = {
    endpoint = "10.120.0.10:564";
    bind = "0.0.0.0:564";
    domain = "lab.r9";
    aname = "fossil";
    keyspec = "dom=lab.r9";
  };
} else { })
