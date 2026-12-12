# Expected error code in BOTH Nix & Rust: E_FOSSIL_MISSING_PARTITION
{ ... }:
{
  networking = {
    sysname = "fossil-bad-part";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  services.fossil.enable = true;
  system.stateVersion = "2026.12";
}
