# theme.colors before theme.borderWidth -> E_DESKTOP_COLOR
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
    theme = { borderWidth = 17; colors.vdbarBadge = "blue"; };
  };

  system.stateVersion = "2026.12";
}
