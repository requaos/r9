# theme.colors.menuItemBg bad colour -> E_DESKTOP_COLOR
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
    theme.colors.menuItemBg = "#12345";
  };

  system.stateVersion = "2026.12";
}
