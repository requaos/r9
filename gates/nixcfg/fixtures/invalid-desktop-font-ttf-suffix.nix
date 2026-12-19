# TTF font path with wrong suffix -> E_DESKTOP_PATH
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
    shell.font = { source = "ttf"; path = "/lib/font/mono/regular.font"; };
  };

  system.stateVersion = "2026.12";
}
