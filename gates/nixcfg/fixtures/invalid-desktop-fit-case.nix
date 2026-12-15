# background.fit is case sensitive -> E_DESKTOP_FIT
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
    background.fit = "Cover";
  };

  system.stateVersion = "2026.12";
}
