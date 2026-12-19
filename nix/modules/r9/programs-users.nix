# Users/principals options, with placeholder seams for time.*.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

  r9pkgs = import ../../pkgs/r9pkgs.nix;

  inRange = lo: hi: v: v >= lo && v <= hi;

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

  userSubmodule = { name, ... }: {
    options = {
      home = mkOption {
        type = types.str;
        default = "/usr/${name}";
        description = "Per-user home directory.";
      };
      groups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group memberships.";
      };
      packages = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Per-user r9pkgs package list.";
      };
      shell = mkOption {
        type = types.str;
        default = "/bin/rc";
        description = "Login shell path.";
      };
      profile = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional per-user profile path.";
      };
    };
  };

  programAssertions = [
    {
      code = "E_GIT_GEOMETRIC_FACTOR";
      assertion = inRange 2 16 config.programs.git.geometricFactor;
      message = "programs.git.geometricFactor must be 2..16";
    }
    {
      code = "E_GIT_PACK_CACHE";
      assertion = inRange 1 4096 config.programs.git.packCacheMiB;
      message = "programs.git.packCacheMiB must be 1..4096";
    }
    {
      code = "E_UNKNOWN_PKG";
      assertion =
        builtins.all
          (user: builtins.all r9pkgs.has_package user.packages)
          (builtins.attrValues config.users.users);
      message = "users.users.<name>.packages entry not found in r9pkgs catalog";
    }
  ];

in
{
  options = {
    users.principals = mkOption {
      type = types.attrsOf (types.submodule principalSubmodule);
      default = { };
      description = "Local operator principals and MeshCert UID/group mappings.";
    };

    users.users = mkOption {
      type = types.attrsOf (types.submodule userSubmodule);
      default = { };
      description = "NixOS-style per-user profiles, shells and package lists.";
    };

    programs.git = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Install and configure r9-git with geometric packfiles.";
      };
      geometricFactor = mkOption {
        type = types.ints.positive;
        default = 2;
        description = "Geometric packfile fanout factor (2..16).";
      };
      packCacheMiB = mkOption {
        type = types.ints.positive;
        default = 16;
        description = "Page-cache budget for 64 KiB paged pack pread (1..4096 MiB).";
      };
      allowFullRepack = mkOption {
        type = types.bool;
        default = false;
        description = "Permit full repacking (preserves QTIMMUTABLE base packs by default).";
      };
      defaultBranch = mkOption {
        type = types.str;
        default = "main";
        description = "Default branch name for new repositories.";
      };
      userName = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional git user.name.";
      };
      userEmail = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional git user.email.";
      };
    };

    programs.toolchain = {
      enable = mkOption {
        type = types.bool;
        default = false;
        description = "Self-hosting Rust/C toolchain configuration.";
      };
      rustcBackend = mkOption {
        type = types.enum [ "cranelift" "llvm" ];
        default = "cranelift";
        description = "Codegen backend for self-hosted rustc.";
      };
      clangEnable = mkOption {
        type = types.bool;
        default = false;
        description = "Stage the clang-compatible C toolchain.";
      };
      apexSysroot = mkOption {
        type = types.str;
        default = "/sys/lib/apex";
        description = "Apex sysroot used by the self-hosting toolchain.";
      };
      vendorDir = mkOption {
        type = types.str;
        default = "/sys/src/r9/vendor";
        description = "Vendored Rust crate directory.";
      };
      pipeProcMacros = mkOption {
        type = types.bool;
        default = true;
        description = "Pipe proc-macro expansions through the host bridge.";
      };
    };

    # Seam for time.* option tree.
  };

  config.system.assertions = programAssertions;
}
