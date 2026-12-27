# First failure: ornaments growthTickMs before defaultTheme -> E_DESKTOP_ORNAMENT_TIMING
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
    ornaments = {
      growthTickMs = 0;
      defaultTheme = "neon";
    };
  };

  system.stateVersion = "2026.12";
}
