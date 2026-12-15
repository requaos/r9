# builtin font with a path -> E_DESKTOP_FONT_SOURCE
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
    shell.font.path = "/lib/font/mono/regular.font";
  };

  system.stateVersion = "2026.12";
}
