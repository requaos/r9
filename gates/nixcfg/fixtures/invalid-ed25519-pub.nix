# Expected error code in BOTH Nix & Rust: E_INVALID_ED25519_PUB_HEX
{ ... }:
{
  networking = {
    sysname = "da-bad-key";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    rootCaPub = "abcd";
  };

  system.stateVersion = "2026.12";
}
