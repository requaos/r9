# Expected error code in BOTH Nix & Rust: E_TOPOLOGY_UNSET
{ ... }:
{
  networking = {
    sysname = "orphan";
    domain = "acme.r9";
  };

  system.stateVersion = "2026.12";
}
