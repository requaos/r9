{ fleetLib }:

let
  fixturesDir = ./fixtures;

  positive = [
    "valid-1a-seed-da.nix"
    "valid-1b-standalone.nix"
    "valid-2-join-gpu.nix"
    "valid-terminal-min.nix"
    "valid-fossil01.nix"
    "valid-venti01.nix"
    "valid-cpu01.nix"
    "valid-dmz-enroll.nix"
    "fleet-acme/da01.nix"
    "fleet-acme/fossil01.nix"
    "fleet-acme/venti01.nix"
    "fleet-acme/cpu01.nix"
    "fleet-acme/enroll01.nix"
  ];

  negative = {
    "invalid-dmz-leak.nix" = "E_DMZ_PRIVILEGE_LEAK";
    "invalid-inline-psk.nix" = "E_INLINE_SECRET_FORBIDDEN";
    "invalid-venti-missing.nix" = "E_FOSSIL_MISSING_LOCAL_VENTI";
    "invalid-sysname.nix" = "E_INVALID_SYSNAME";
    "invalid-topology-conflict.nix" = "E_TOPOLOGY_CONFLICT";
    "invalid-topology-unset.nix" = "E_TOPOLOGY_UNSET";
    "invalid-ed25519-pub.nix" = "E_INVALID_ED25519_PUB_HEX";
    "invalid-token-file.nix" = "E_MISSING_TOKEN_FILE";
    "invalid-venti-partitions.nix" = "E_VENTI_MISSING_PARTITIONS";
    "invalid-fossil-partition.nix" = "E_FOSSIL_MISSING_PARTITION";
    "invalid-dmz-mode.nix" = "E_DMZ_REQUIRES_SUBORDINATE_MODE";
    "invalid-argv-limit.nix" = "E_ARGV_LIMIT_128B";
  };

  fleetNodes = import ./fixtures/fleet-acme;

  evalNode = arch: name: fleetLib.evalR9Node {
    module = fixturesDir + "/${name}";
    inherit arch;
  };

  negativeCodes = arch: name:
    builtins.map
      (assertion: assertion.code)
      (builtins.filter
        (assertion: !assertion.assertion)
        (evalNode arch name).config.system.assertions);

  matrixFor = arch: {
    positive = builtins.listToAttrs (map
      (name: {
        inherit name;
        value = builtins.toJSON (evalNode arch name).spec;
      })
      positive);

    negative = builtins.listToAttrs (map
      (name: {
        inherit name;
        value = {
          success = (builtins.tryEval
            (builtins.deepSeq (evalNode arch name).spec true)).success;
          codes = negativeCodes arch name;
        };
      })
      (builtins.attrNames negative));
  };

  fleetFor = arch: fleetLib.evalR9Fleet {
    domain = "acme.r9";
    inherit arch;
    nodes = fleetNodes;
  };

  caA = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
  caB = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";

  authority = sysname: {
    networking = {
      inherit sysname;
      domain = "acme.r9";
    };
    mesh.authority = {
      enable = true;
      mode = "standalone";
      rootCaPub = caA;
    };
    system.stateVersion = "2026.12";
  };

  join = sysname: {
    networking = {
      inherit sysname;
      domain = "acme.r9";
    };
    mesh.join = {
      enable = true;
      rootCaPub = caA;
    };
    system.stateVersion = "2026.12";
  };

  withDomain = domain: base: base // {
    networking = base.networking // { inherit domain; };
  };

  withIpv4 = address: base: base // {
    networking = base.networking // {
      interfaces.ether0.ipv4 = {
        inherit address;
        gateway = null;
      };
    };
  };

  withAuthorityPin = rootCaPub: base: base // {
    mesh = base.mesh // {
      authority = base.mesh.authority // { inherit rootCaPub; };
    };
  };

  withJoinPin = rootCaPub: base: base // {
    mesh = base.mesh // {
      join = base.mesh.join // { inherit rootCaPub; };
    };
  };

  withRequestedGroups = requestedGroups: base: base // {
    mesh = base.mesh // {
      join = base.mesh.join // { inherit requestedGroups; };
    };
  };

  fossil = sysname: join sysname // {
    services.fossil = {
      enable = true;
      partition = "/dev/sdC0/fossil";
    };
  };

  fleetNegativeCases = {
    "no-authority" = {
      nodes = {
        j1 = join "j1";
        j2 = join "j2";
      };
      expected = "E_FLEET_NO_AUTHORITY";
    };

    "duplicate-sysname" = {
      nodes = {
        a = authority "da01";
        b = authority "da01";
      };
      expected = "E_FLEET_DUP_SYSNAME";
    };

    "duplicate-ipv4" = {
      nodes = {
        a = withIpv4 "10.0.0.2/24" (authority "da01");
        b = withIpv4 "10.0.0.2/24" (join "node02");
      };
      expected = "E_FLEET_DUP_IPV4";
    };

    "domain-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withDomain "other.r9" (join "node02");
      };
      expected = "E_FLEET_DOMAIN_MISMATCH";
    };

    "authority-pin-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withAuthorityPin caB (authority "da02");
      };
      expected = "E_FLEET_CA_PIN_MISMATCH";
    };

    "join-pin-mismatch" = {
      nodes = {
        a = authority "da01";
        b = withJoinPin caB (join "node02");
      };
      expected = "E_FLEET_CA_PIN_MISMATCH";
    };

    "unknown-group" = {
      nodes = {
        a = authority "da01";
        b = withRequestedGroups [ "nope" ] (join "node02");
      };
      expected = "E_FLEET_UNKNOWN_GROUP";
    };

    "orphan-fossil" = {
      nodes = {
        a = authority "da01";
        b = fossil "fossil02";
      };
      expected = "E_FLEET_NO_VENTI_PROVIDER";
    };
  };

  fleetNegativeFor = arch: builtins.mapAttrs
    (_name: case:
      let diagnostics = fleetLib.evalR9FleetDiagnostics {
        domain = "acme.r9";
        inherit arch;
        nodes = case.nodes;
      };
      in
      {
        ok = diagnostics.ok;
        errors = diagnostics.errors;
        expected = case.expected;
      })
    fleetNegativeCases;

in
{
  inherit positive negative fleetNodes evalNode negativeCodes matrixFor fleetFor fleetNegativeFor;
}
