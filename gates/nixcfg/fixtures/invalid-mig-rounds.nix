# Expected error code in BOTH Nix & Rust: E_MIG_ROUNDS_RANGE
{ ... }:
{
  networking = {
    sysname = "mig-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;

  services.cpu.migration = {
    maxPreCopyRounds = 33;
  };

  system.stateVersion = "2026.12";
}
