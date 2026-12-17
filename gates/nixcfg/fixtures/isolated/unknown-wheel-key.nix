# Unknown option: input.scroll.wheel.speed.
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
    input.scroll.wheel.speed = 2;
  };

  system.stateVersion = "2026.12";
}
