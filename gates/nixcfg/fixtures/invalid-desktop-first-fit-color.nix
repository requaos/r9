# fit before background.color -> E_DESKTOP_FIT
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
    background = { fit = "zoom"; color = "blue"; };
  };

  system.stateVersion = "2026.12";
}
