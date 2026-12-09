{ lib }:

let
  baseModule = ../modules/r9-node-options.nix;

  evalR9Node =
    { module
    , arch ? "x86_64"
    , extraModules ? [ ]
    }:
    let
      evaluated = lib.evalModules {
        modules = [ baseModule module ] ++ extraModules;
        specialArgs = { inherit arch; };
      };
    in
    {
      inherit (evaluated) config options;
      # Accessing normalizedSpec forces every [E_*] assertion.
      spec = evaluated.config.system.build.normalizedSpec;
    };

  evalR9Fleet =
    { domain
    , arch ? "x86_64"
    , nodes # Attrset of { da01 = ./da01.nix; gpu04 = ./gpu04.nix; ... }
    }:
    let
      evaluatedNodes = lib.mapAttrs (_name: mod: evalR9Node {
        module = mod;
        inherit arch;
      }) nodes;

      specs = lib.mapAttrs (_: n: n.spec) evaluatedNodes;
      nodeList = builtins.attrValues specs;

      primaryAuthorities = builtins.filter (s:
        s.authority.enable && s.authority.mode != "subordinate-enroll"
      ) nodeList;

      authorityGroupRegistry =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.groups
        else {
          wheel = 0;
          compute = 1;
          storage = 2;
          gpu = 3;
          members = 4;
        };

      knownGroupNames = builtins.attrNames authorityGroupRegistry;

      findDuplicates = xs:
        let
          counts = builtins.foldl' (acc: x:
            acc // { ${x} = (acc.${x} or 0) + 1; }
          ) { } xs;
        in
        builtins.attrNames (lib.filterAttrs (_: c: c > 1) counts);

      dupSysnames = findDuplicates (map (s: s.sysname) nodeList);

      staticIps = lib.concatMap (n:
        let
          ifaces = builtins.attrValues n.config.networking.interfaces;
        in
        lib.concatMap (ifc:
          if builtins.isAttrs ifc.ipv4 then [ ifc.ipv4.address ] else [ ]
        ) ifaces
      ) (builtins.attrValues evaluatedNodes);

      dupStaticIps = findDuplicates staticIps;

      wrongDomainNodes = builtins.filter (s: s.domain != domain) nodeList;

      expectedCaPub =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.rootCaPub
        else null;

      caPinMismatches =
        if expectedCaPub == null then [ ]
        else builtins.filter (s:
          s.join.enable && s.join.rootCaPub != null && s.join.rootCaPub != expectedCaPub
        ) nodeList;

      unknownGroupRefs = lib.concatMap (s:
        let
          referenced =
            s.join.requestedGroups
            ++ s.services.cpu.requiredGroups
            ++ s.services.gpu.requiredGroups
            ++ s.authority.attenuatedGroups;
          bad = builtins.filter (g: !(builtins.elem g knownGroupNames)) referenced;
        in
        map (g: "${s.sysname}:${g}") bad
      ) nodeList;

      anyVentiInFleet = builtins.any (s: s.services.venti.enable) nodeList;
      orphanFossilNodes =
        if anyVentiInFleet then [ ]
        else builtins.filter (s:
          s.services.fossil.enable && s.services.fossil.ventiTarget == "discover"
        ) nodeList;

      fleetErrors =
        lib.optional (primaryAuthorities == [ ])
          "[E_FLEET_NO_AUTHORITY] fleet '${domain}' has no primary mesh.authority node"
        ++ lib.optional (dupSysnames != [ ])
          "[E_FLEET_DUP_SYSNAME] duplicate networking.sysname in fleet: ${lib.concatStringsSep ", " dupSysnames}"
        ++ lib.optional (dupStaticIps != [ ])
          "[E_FLEET_DUP_IPV4] duplicate static IPv4 CIDR across fleet nodes: ${lib.concatStringsSep ", " dupStaticIps}"
        ++ lib.optional (wrongDomainNodes != [ ])
          "[E_FLEET_DOMAIN_MISMATCH] node(s) declare domain != '${domain}': ${lib.concatMapStringsSep ", " (s: s.sysname) wrongDomainNodes}"
        ++ lib.optional (caPinMismatches != [ ])
          "[E_FLEET_CA_PIN_MISMATCH] joining node rootCaPub disagrees with authority '${expectedCaPub}': ${lib.concatMapStringsSep ", " (s: s.sysname) caPinMismatches}"
        ++ lib.optional (unknownGroupRefs != [ ])
          "[E_FLEET_UNKNOWN_GROUP] undefined group(s) not in authority registry: ${lib.concatStringsSep ", " unknownGroupRefs}"
        ++ lib.optional (orphanFossilNodes != [ ])
          "[E_FLEET_NO_VENTI_PROVIDER] fossil node(s) request ventiTarget=\"discover\" but 0 fleet nodes enable services.venti: ${lib.concatMapStringsSep ", " (s: s.sysname) orphanFossilNodes}";

    in
    if fleetErrors != [ ] then
      throw "Plan r9 fleet validation failed for domain '${domain}':\n${lib.concatStringsSep "\n" fleetErrors}"
    else
      {
        inherit domain arch specs;
        nodes = evaluatedNodes;
        jsonManifest = builtins.toJSON specs;
      };

in
{
  inherit evalR9Node evalR9Fleet;
}
