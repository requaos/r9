# theme.preset outside the closed set -> E_DESKTOP_PRESET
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
    theme.preset = "solarized";
  };

  system.stateVersion = "2026.12";
}
