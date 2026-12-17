# The classic seed with wheel input off (input.scroll.wheel.enable, amendment
# 2026-12-17): rio drops every detent; the default run switches to it and back.
{ ... }:
{
  networking = {
    sysname = "evdesk";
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
