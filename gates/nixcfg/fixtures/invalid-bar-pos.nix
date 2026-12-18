# Expected error code in BOTH Nix & Rust: E_DESKTOP_BAR_POS
{ ... }:
{
  networking = {
    sysname = "barpos";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    bar.position = "middle";
  };

  system.stateVersion = "2026.12";
}
