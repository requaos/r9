# Expected error code in BOTH Nix & Rust: E_DISCOVER_TIMEOUT_ORDER
{ ... }:
{
  networking = {
    sysname = "discover-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;

  mesh.discover = {
    unhealthyAfterSec = 330;
    deadAfterSec = 30;
  };

  system.stateVersion = "2026.12";
}
