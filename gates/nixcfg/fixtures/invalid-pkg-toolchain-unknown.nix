# Expected error code in BOTH Nix & Rust: E_UNKNOWN_PKG
{ ... }:
{
  networking = {
    sysname = "tcbadpkg";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  environment.systemPackages = [ "rustc-nightly" ];

  system.stateVersion = "2026.12";
}
