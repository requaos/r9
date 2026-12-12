# Expected error code in BOTH Nix & Rust: E_INVALID_SYSNAME
{ ... }:
{
  networking = {
    sysname = "Bad_Name";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  system.stateVersion = "2026.12";
}
