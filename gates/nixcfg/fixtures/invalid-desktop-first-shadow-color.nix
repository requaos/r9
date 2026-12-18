# dropShadow geometry before dropShadow.color -> E_DESKTOP_SHADOW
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
    effects.dropShadow = { spread = 33; color = "black"; };
  };

  system.stateVersion = "2026.12";
}
