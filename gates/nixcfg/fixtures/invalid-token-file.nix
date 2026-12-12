# Expected error code in BOTH Nix & Rust: E_MISSING_TOKEN_FILE
{ ... }:
{
  networking = {
    sysname = "join-bad-token";
    domain = "acme.r9";
  };

  mesh.join = {
    enable = true;
    enrollmentMethod = "token-file";
  };

  system.stateVersion = "2026.12";
}
