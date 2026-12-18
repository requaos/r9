# windowOpacity before shell.font.source -> E_DESKTOP_OPACITY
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
    effects.windowOpacity.focused = 101;
    shell.font.source = "ttf";
  };

  system.stateVersion = "2026.12";
}
