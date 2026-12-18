# Wheel input off (CONTRACT.md amendment 2026-12-17): rio drops every detent.
{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    input.scroll.wheel.enable = false;
  };

  system.stateVersion = "2026.12";
}
