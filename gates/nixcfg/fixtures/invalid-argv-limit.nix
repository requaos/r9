# Expected error code in BOTH Nix & Rust: E_ARGV_LIMIT_128B
{ ... }:
{
  networking = {
    sysname = "argv-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  boot.kernelParams = [
    "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
  ];

  system.stateVersion = "2026.12";
}
