# shell.font.padding below 0 -> E_DESKTOP_FONT_METRICS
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
    shell.font.padding = -1;
  };

  system.stateVersion = "2026.12";
}
