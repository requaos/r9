# Expected error code in BOTH Nix & Rust: E_SOURCE_TREE_INVALID_PKG
{ ... }:
{
  networking = {
    sysname = "pkgs";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  environment.sourceTrees = [ "migd" ];

  system.stateVersion = "2026.12";
}
