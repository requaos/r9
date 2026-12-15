# theme.borderWidth above 16 -> E_DESKTOP_BORDER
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
  };

  system.stateVersion = "2026.12";
}
