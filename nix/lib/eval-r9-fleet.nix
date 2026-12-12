{ lib }:

let
  baseModule = ../modules/r9-node-options.nix;

  defaultGroupRegistry = {
    wheel = 0;
    compute = 1;
    storage = 2;
    gpu = 3;
    members = 4;
  };

  # Evaluate one Plan r9 node module and expose its canonical projection.
  evalR9Node =
    { module
    , arch ? "x86_64"
    , extraModules ? [ ]
    , specialArgs ? { }
    }:
    let
      evaluated = lib.evalModules {
        modules = [ baseModule module ] ++ extraModules;
        specialArgs = specialArgs // { inherit arch; };
      };
    in
    {
      inherit (evaluated) config options;
      # Accessing normalizedSpec forces every [E_*] assertion.
      spec = evaluated.config.system.build.normalizedSpec;
    };

  # Evaluate a fleet and return diagnostics instead of throwing.  The public
  # evalR9Fleet wrapper turns a non-empty error list into a single throw.
  evalR9FleetDiagnostics =
    { domain
    , arch ? "x86_64"
    , nodes
    , extraModules ? [ ]
    , specialArgs ? { }
    }:
    let
      evaluatedNodes = lib.mapAttrs (_name: mod: evalR9Node {
        module = mod;
        inherit arch extraModules specialArgs;
      }) nodes;

      specs = lib.mapAttrs (_: node: node.spec) evaluatedNodes;
      nodeList = builtins.attrValues specs;

      primaryAuthorities = builtins.filter
        (spec: spec.authority.enable && spec.authority.mode != "subordinate-enroll")
        nodeList;

      authorityGroupRegistry =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.groups
        else defaultGroupRegistry;

      knownGroupNames = builtins.attrNames authorityGroupRegistry;

      findDuplicates = values:
        let
          counts = builtins.foldl'
            (acc: value: acc // { ${value} = (acc.${value} or 0) + 1; })
            { }
            values;
        in
        builtins.attrNames (lib.filterAttrs (_: count: count > 1) counts);

      dupSysnames = findDuplicates (map (spec: spec.sysname) nodeList);

      staticIps = lib.concatMap
        (node:
          let interfaces = builtins.attrValues node.config.networking.interfaces;
          in lib.concatMap
            (iface: if builtins.isAttrs iface.ipv4 then [ iface.ipv4.address ] else [ ])
            interfaces)
        (builtins.attrValues evaluatedNodes);

      dupStaticIps = findDuplicates staticIps;

      wrongDomainNodes = builtins.filter (spec: spec.domain != domain) nodeList;

      primaryAuthorityPins = map (spec: spec.authority.rootCaPub) primaryAuthorities;
      authorityPinMismatches =
        if builtins.length (lib.unique primaryAuthorityPins) > 1
        then primaryAuthorities
        else [ ];

      expectedCaPub =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.rootCaPub
        else null;

      joinPinMismatches =
        if expectedCaPub == null then [ ]
        else builtins.filter
          (spec: spec.join.enable && spec.join.rootCaPub != null && spec.join.rootCaPub != expectedCaPub)
          nodeList;

      unknownGroupRefs = lib.concatMap
        (spec:
          let
            referenced =
              spec.join.requestedGroups
              ++ spec.services.cpu.requiredGroups
              ++ spec.services.gpu.requiredGroups
              ++ spec.authority.attenuatedGroups;
            bad = builtins.filter (group: !(builtins.elem group knownGroupNames)) referenced;
          in
          map (group: "${spec.sysname}:${group}") bad)
        nodeList;

      anyVentiInFleet = builtins.any (spec: spec.services.venti.enable) nodeList;
      orphanFossilNodes =
        if anyVentiInFleet then [ ]
        else builtins.filter
          (spec: spec.services.fossil.enable && spec.services.fossil.ventiTarget == "discover")
          nodeList;

      nameOf = spec: spec.sysname;

      fleetErrors =
        lib.optional (primaryAuthorities == [ ])
          "[E_FLEET_NO_AUTHORITY] fleet '${domain}' has no primary mesh.authority node"
        ++ lib.optional (dupSysnames != [ ])
          "[E_FLEET_DUP_SYSNAME] duplicate networking.sysname in fleet: ${lib.concatStringsSep ", " dupSysnames}"
        ++ lib.optional (dupStaticIps != [ ])
          "[E_FLEET_DUP_IPV4] duplicate static IPv4 CIDR across fleet nodes: ${lib.concatStringsSep ", " dupStaticIps}"
        ++ lib.optional (wrongDomainNodes != [ ])
          "[E_FLEET_DOMAIN_MISMATCH] node(s) declare domain != '${domain}': ${lib.concatMapStringsSep ", " nameOf wrongDomainNodes}"
        ++ lib.optional (authorityPinMismatches != [ ])
          "[E_FLEET_CA_PIN_MISMATCH] primary authorities disagree on rootCaPub: ${lib.concatMapStringsSep ", " nameOf authorityPinMismatches}"
        ++ lib.optional (joinPinMismatches != [ ])
          "[E_FLEET_CA_PIN_MISMATCH] joining node rootCaPub disagrees with authority '${expectedCaPub}': ${lib.concatMapStringsSep ", " nameOf joinPinMismatches}"
        ++ lib.optional (unknownGroupRefs != [ ])
          "[E_FLEET_UNKNOWN_GROUP] undefined group(s) not in authority registry: ${lib.concatStringsSep ", " unknownGroupRefs}"
        ++ lib.optional (orphanFossilNodes != [ ])
          "[E_FLEET_NO_VENTI_PROVIDER] fossil node(s) request ventiTarget=\"discover\" but 0 fleet nodes enable services.venti: ${lib.concatMapStringsSep ", " nameOf orphanFossilNodes}";

    in
    {
      inherit domain arch specs;
      nodes = evaluatedNodes;
      ok = fleetErrors == [ ];
      errors = fleetErrors;
      jsonManifest = builtins.toJSON specs;
    };

  evalR9Fleet = args:
    let diagnostics = evalR9FleetDiagnostics args;
    in
    if diagnostics.ok then
      {
        inherit (diagnostics) domain arch specs nodes jsonManifest;
      }
    else
      throw "Plan r9 fleet validation failed for domain '${diagnostics.domain}':\n${lib.concatStringsSep "\n" diagnostics.errors}";

in
{
  inherit evalR9Node evalR9Fleet evalR9FleetDiagnostics;
}
