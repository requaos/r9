# shell.font.weight outside the closed set -> E_DESKTOP_FONT_WEIGHT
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
    shell.font.weight = "light";
  };

  system.stateVersion = "2026.12";
}
