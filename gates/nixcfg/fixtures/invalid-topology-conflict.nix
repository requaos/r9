# Expected error code in BOTH Nix & Rust: E_TOPOLOGY_CONFLICT
{ ... }:
{
  networking = {
    sysname = "conflict";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  mesh.join.enable = true;
  system.stateVersion = "2026.12";
}
