# Expected error code in BOTH Nix & Rust: E_INITRD_FORBIDDEN_PKG
{ ... }:
{
  networking = {
    sysname = "tcbadinit";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  boot.initrd.packages = [ "boot" "rust-lld" ];

  system.stateVersion = "2026.12";
}
