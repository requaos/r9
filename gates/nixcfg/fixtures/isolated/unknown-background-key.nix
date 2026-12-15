# Unknown option: background.opacity.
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
    background.opacity = 50;
  };

  system.stateVersion = "2026.12";
}
