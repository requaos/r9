# Expected error code in BOTH Nix & Rust: E_SOURCE_TREE_INVALID_PKG
{ ... }:
{
  networking = {
    sysname = "tcbadsrc";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  environment.sourceTrees = [ "apex-sysroot" ];

  system.stateVersion = "2026.12";
}
