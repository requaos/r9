# shell.font.scale below 1 -> E_DESKTOP_FONT_METRICS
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
    shell.font.scale = 0;
  };

  system.stateVersion = "2026.12";
}
