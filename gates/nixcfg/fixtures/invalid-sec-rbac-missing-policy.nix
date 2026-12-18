# Expected error code in BOTH Nix & Rust: E_RBAC_POLICY_REQUIRED
{ ... }:
{
  networking = {
    sysname = "rbac-bad";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  security.rbac = {
    enable = true;
    policyPath = null;
    trustKeyPath = "/cfg/r9/rbac.trust.pub";
    membershipPath = "/cfg/r9/rbac.members";
  };

  system.stateVersion = "2026.12";
}
