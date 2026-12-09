# Expected error code in BOTH Nix & Rust: E_INLINE_SECRET_FORBIDDEN
{ ... }:
{
  networking = {
    sysname = "da-bad";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "company-seed";
    clusterPskRef = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567";
  };

  system.stateVersion = "2026.12";
}
