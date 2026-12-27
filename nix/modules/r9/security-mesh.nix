# Mesh authority/join/discovery, CPU, DMZ and ccAgent options and assertions.
{ config, lib, ... }:

let
  inherit (lib)
    mkEnableOption
    mkOption
    types
    ;

  isHexString = len: s:
    (builtins.stringLength s == len)
    && (builtins.match "[0-9a-fA-F]{${toString len}}" s != null);

  defaultGroups = {
    wheel = 0;
    compute = 1;
    storage = 2;
    gpu = 3;
    members = 4;
  };

  defaultSigningKid =
    if config.mesh.authority.mode == "company-seed" then 2 else 1;

in
{
  options = {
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
        unhealthyAfterSec = mkOption {
          type = types.ints.positive;
          default = 30;
          description = "Seconds without a heartbeat before a node is marked unhealthy.";
        };
        deadAfterSec = mkOption {
          type = types.ints.positive;
          default = 330;
          description = "Seconds without a heartbeat before a node is marked dead.";
        };
        softUnionMounts = mkOption {
          type = types.bool;
          default = true;
          description = "Keep healthy peer mounts active when a sibling node goes unhealthy.";
        };
        meshScale = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional meshscale= boot token value.";
        };
      };

      rbac = {
        policySeq = mkOption {
          type = types.ints.u32;
          default = 0;
          description = "Canonical mesh.rbac quota policy sequence (R9RBAC02 full u64 on wire; config is u32-bounded here).";
        };
        quotaProfiles = mkOption {
          type = types.attrs;
          default = { };
          description = "Named reusable QuotaProfile attribute sets.";
        };
        roles = mkOption {
          type = types.attrs;
          default = { };
          description = "Role quota bindings alongside role permission/scope fields.";
        };
        scopes = mkOption {
          type = types.attrs;
          default = { };
          description = "Path-scoped guardrail and role quota bindings.";
        };
        federation = mkOption {
          type = types.attrs;
          default = { };
          description = "Federated provider hard ceilings keyed by provider name.";
        };
        principalOverrides = mkOption {
          type = types.attrs;
          default = { };
          description = "Direct principal quota overrides.";
        };
      };
    };

    security = {
      factotum = {
        vaultPath = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Absolute path or nvram:// URI for the factotum vault, never an inline secret.";
        };
        vaultVersion = mkOption {
          type = types.enum [ "v1" "v2" ];
          default = "v2";
          description = "Factotum vault format version.";
        };
        noiseIkV2 = {
          enable = mkOption {
            type = types.bool;
            default = true;
            description = "Enable the Noise IK v2 handshake profile.";
          };
        };
        autoReloadCrl = mkOption {
          type = types.bool;
          default = true;
          description = "Reload revoked.roar CRL updates automatically.";
        };
        residentProfile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional resident key profile name.";
        };
        supervise = mkOption {
          type = types.bool;
          default = true;
          description = "Run factotum under the supervisor.";
        };
      };

      rbac = {
        enable = mkOption {
          type = types.bool;
          default = false;
          description = "Enable role-based access control enforcement.";
        };
        policyPath = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Absolute path to the RBAC policy when enabled.";
        };
        trustKeyPath = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Absolute path or 64-hex Ed25519 public key for RBAC trust.";
        };
        membershipPath = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Absolute path or nvram:// URI for RBAC membership data.";
        };
      };
    };

    services = {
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
          listenAddr = mkOption {
            type = types.str;
            default = "0.0.0.0:17039";
            description = "migd 9P listener address.";
          };
          mode = mkOption {
            type = types.enum [ "live" "sim" ];
            default = "live";
            description = "migd backend mode.";
          };
          maxPreCopyRounds = mkOption {
            type = types.ints.positive;
            default = 8;
            description = "Maximum pre-copy rounds (1..=32).";
          };
          stopAndCopyThresholdPages = mkOption {
            type = types.ints.positive;
            default = 256;
            description = "Dirty-page threshold for stop-and-copy.";
          };
          cutoverDeadlineMs = mkOption {
            type = types.ints.positive;
            default = 2000;
            description = "Milliseconds budget for final cutover.";
          };
          allowV3Principal = mkOption {
            type = types.bool;
            default = true;
            description = "Allow v3 principal migration handshakes.";
          };
          evacuateOnDrain = mkOption {
            type = types.bool;
            default = true;
            description = "Evacuate live processes when the node drains.";
          };
        };
      };

      roads = {
        enable = mkOption {
          type = types.bool;
          default = false;
          description = "Run the roadssrv R9 roads authority daemon.";
        };
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!17044";
          description = "roadssrv listen address.";
        };
        issuerUrl = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Issuer URL required when roadssrv is enabled.";
        };
        storePath = mkOption {
          type = types.str;
          default = "/cfg/r9/roads";
          description = "Absolute path or nvram:// URI for the roads store.";
        };
        crlPublishIntervalSec = mkOption {
          type = types.ints.positive;
          default = 300;
          description = "CRL publication interval in seconds.";
        };
      };

      enrollsrv = {
        enable = mkOption {
          type = types.bool;
          default = config.services.dmz.enroll.enable;
          description = "Run the enrollment daemon; defaults to the DMZ enroll role.";
        };
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!17038";
          description = "enrollsrv listen address.";
        };
        ticketStorePath = mkOption {
          type = types.str;
          default = "/cfg/r9/enroll/tickets";
          description = "Absolute path or nvram:// URI for the ticket store.";
        };
        certTtlHours = mkOption {
          type = types.ints.positive;
          default = 720;
          description = "Issued certificate lifetime in hours.";
        };
        offlineV2 = {
          enable = mkOption {
            type = types.bool;
            default = true;
            description = "Enable offline v2 enrollment bundles.";
          };
        };
      };

      crlsync = {
        enable = mkOption {
          type = types.bool;
          default = config.mesh.join.enable;
          description = "Run crlsync; defaults to mesh join membership.";
        };
        pollIntervalSec = mkOption {
          type = types.ints.positive;
          default = 60;
          description = "CRL poll interval in seconds.";
        };
        keyFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional key file passed as crlsync -k; null uses /mnt/factotum/ctl.";
        };
        sources = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "CRL source domains or directories.";
        };
        targetPath = mkOption {
          type = types.str;
          default = "/cfg/r9/revoked.roar";
          description = "Absolute path or nvram:// URI for the synced CRL.";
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
  };

  config.system.assertions = [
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
      code = "E_RBAC_POLICY_REQUIRED";
      assertion =
        !config.security.rbac.enable
        || (config.security.rbac.policyPath != null && lib.hasPrefix "/" config.security.rbac.policyPath);
      message = "security.rbac.policyPath must be an absolute path when security.rbac.enable is true";
    }
    {
      code = "E_ROADS_ISSUER_REQUIRED";
      assertion =
        !config.services.roads.enable
        || (config.services.roads.issuerUrl != null && config.services.roads.issuerUrl != "");
      message = "services.roads.issuerUrl is required when services.roads.enable is true";
    }
    {
      code = "E_DISCOVER_TIMEOUT_ORDER";
      assertion = config.mesh.discover.deadAfterSec > config.mesh.discover.unhealthyAfterSec;
      message = "mesh.discover.deadAfterSec must be greater than mesh.discover.unhealthyAfterSec";
    }
    {
      code = "E_MIG_ROUNDS_RANGE";
      assertion =
        config.services.cpu.migration.maxPreCopyRounds >= 1
        && config.services.cpu.migration.maxPreCopyRounds <= 32;
      message = "services.cpu.migration.maxPreCopyRounds must be in 1..=32";
    }
    {
      code = "E_INLINE_SECRET_FORBIDDEN";
      assertion =
        let
          isRef = s: lib.hasPrefix "/" s || lib.hasPrefix "nvram://" s;
        in
        (config.security.factotum.vaultPath == null || isRef config.security.factotum.vaultPath)
        && (
          config.security.rbac.trustKeyPath == null
          || isRef config.security.rbac.trustKeyPath
          || isHexString 64 config.security.rbac.trustKeyPath
        )
        && (config.security.rbac.membershipPath == null || isRef config.security.rbac.membershipPath)
        && (
          config.security.rbac.policyPath == null
          || config.security.rbac.enable
          || isRef config.security.rbac.policyPath
        )
        && isRef config.services.roads.storePath
        && isRef config.services.enrollsrv.ticketStorePath
        && isRef config.services.crlsync.targetPath;
      message = "security key/vault/token paths must be absolute paths or nvram:// URIs (or a 64-hex Ed25519 pubkey for trustKeyPath), never inline secrets";
    }
  ];
}
