# shell.font.family before path syntax -> E_DESKTOP_FONT_SOURCE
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
    shell.font = { family = "sans"; path = "x.font"; };
  };

  system.stateVersion = "2026.12";
}
