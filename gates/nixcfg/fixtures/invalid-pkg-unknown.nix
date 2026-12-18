# Expected error code in BOTH Nix & Rust: E_UNKNOWN_PKG
{ ... }:
{
  networking = {
    sysname = "pkgu";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  environment.systemPackages = [ "not-a-real-package" ];

  system.stateVersion = "2026.12";
}
