# background.color before theme.preset -> E_DESKTOP_COLOR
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
    background.color = "blue";
    theme.preset = "neon";
  };

  system.stateVersion = "2026.12";
}
