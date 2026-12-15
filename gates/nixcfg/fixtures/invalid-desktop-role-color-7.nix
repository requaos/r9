# theme.colors.vdbarBadge with seven hex digits -> E_DESKTOP_COLOR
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
    theme.colors.vdbarBadge = "#1234567";
  };

  system.stateVersion = "2026.12";
}
