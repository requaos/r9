# Expected error code in BOTH Nix & Rust: E_FOSSIL_MISSING_LOCAL_VENTI
{ ... }:
{
  networking = {
    sysname = "fossil-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;

  services.fossil = {
    enable = true;
    partition = "/dev/sdC0/fossil";
    ventiTarget = "local";
  };
  services.venti.enable = false;

  system.stateVersion = "2026.12";
}
