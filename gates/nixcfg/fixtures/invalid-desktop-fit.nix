# background.fit outside the closed set -> E_DESKTOP_FIT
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
    background.fit = "zoom";
  };

  system.stateVersion = "2026.12";
}
