# Users/principals options, with placeholder seams for programs.* and time.*.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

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

in
{
  options = {
    users.principals = mkOption {
      type = types.attrsOf (types.submodule principalSubmodule);
      default = { };
      description = "Local operator principals and MeshCert UID/group mappings.";
    };

    # Seams for N1C: programs.* and time.* option trees land here.
  };
}
