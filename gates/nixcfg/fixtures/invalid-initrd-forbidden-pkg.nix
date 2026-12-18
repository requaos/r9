# Expected error code in BOTH Nix & Rust: E_INITRD_FORBIDDEN_PKG
{ ... }:
{
  networking = {
    sysname = "pkgi";
    domain = "acme.r9";
  };

  mesh.authority.enable = true;
  boot.initrd.packages = [ "boot" "fossilsrv" "rio" ];

  system.stateVersion = "2026.12";
}
