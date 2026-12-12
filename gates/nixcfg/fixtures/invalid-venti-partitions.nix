# Expected error code in BOTH Nix & Rust: E_VENTI_MISSING_PARTITIONS
{ ... }:
{
  networking = {
    sysname = "venti-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  services.venti.enable = true;
  system.stateVersion = "2026.12";
}
