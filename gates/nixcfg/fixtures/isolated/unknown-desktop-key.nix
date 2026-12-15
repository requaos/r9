# Unknown option: services.desktop.themes.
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

  services.desktop.themes.preset = "dark";

  system.stateVersion = "2026.12";
}
