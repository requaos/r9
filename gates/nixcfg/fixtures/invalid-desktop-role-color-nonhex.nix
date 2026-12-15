# theme.colors.desktop with a non-hex digit -> E_DESKTOP_COLOR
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
    theme.colors.desktop = "#77777g";
  };

  system.stateVersion = "2026.12";
}
