# windowOpacity.unfocused below 0 -> E_DESKTOP_OPACITY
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
    effects.windowOpacity.unfocused = -1;
  };

  system.stateVersion = "2026.12";
}
