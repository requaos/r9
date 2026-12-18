# Expected error code in BOTH Nix & Rust: E_ROADS_ISSUER_REQUIRED
{ ... }:
{
  networking = {
    sysname = "roads-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;

  services.roads = {
    enable = true;
    issuerUrl = null;
  };

  system.stateVersion = "2026.12";
}
