# Expected error code in BOTH Nix & Rust: E_BOOT_ROOT_DEVICE_REQUIRED
{ ... }:
{
  networking = {
    sysname = "boot-bad";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  boot.root.method = "fossil";
  system.stateVersion = "2026.12";
}
