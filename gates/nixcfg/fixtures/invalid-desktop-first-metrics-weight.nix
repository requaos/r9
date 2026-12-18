# metrics before weight -> E_DESKTOP_FONT_METRICS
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
    shell.font = { padding = 33; weight = "thin"; };
  };

  system.stateVersion = "2026.12";
}
