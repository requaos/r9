# window bevel border cross-check before dropShadow -> E_DESKTOP_BORDER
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
    theme.borderWidth = 1;
    theme.window.bevel.enable = true;
    effects.dropShadow.offsetX = -129;
  };

  system.stateVersion = "2026.12";
}
