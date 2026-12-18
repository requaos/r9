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
  ];
}
