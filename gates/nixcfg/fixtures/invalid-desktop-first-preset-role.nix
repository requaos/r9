# theme.preset before theme.colors -> E_DESKTOP_PRESET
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
    theme = { preset = "neon"; colors.desktop = "blue"; };
  };

  system.stateVersion = "2026.12";
}
