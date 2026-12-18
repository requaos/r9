# Expected error code in BOTH Nix & Rust: E_UNKNOWN_PKG
{ ... }:
{
  networking = {
    sysname = "userpkg";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  users.users.glenda = {
    packages = [ "bar" "not-a-real-package" ];
  };

  system.stateVersion = "2026.12";
}
