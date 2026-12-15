# theme.borderWidth before dropShadow geometry -> E_DESKTOP_BORDER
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
    theme.borderWidth = 17;
    effects.dropShadow.offsetX = -129;
  };

  system.stateVersion = "2026.12";
}
