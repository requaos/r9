# path syntax before builtin-requires-null -> E_DESKTOP_PATH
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
    shell.font.path = "lib/font/x.font";
  };

  system.stateVersion = "2026.12";
}
