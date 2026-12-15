# background.image: control byte -> E_DESKTOP_PATH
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
    background.image = "/lib/wall\tpaper.png";
  };

  system.stateVersion = "2026.12";
}
