# Expected error code in BOTH Nix & Rust: E_VENTI_BUDGET_MIN
{ ... }:
{
  networking = {
    sysname = "venti-budget-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  services.venti.budgetMiB = 32;
  system.stateVersion = "2026.12";
}
