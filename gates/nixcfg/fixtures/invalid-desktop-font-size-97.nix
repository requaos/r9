# shell.font.size above 96 -> E_DESKTOP_FONT_METRICS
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
    shell.font.size = 97;
  };

  system.stateVersion = "2026.12";
}
