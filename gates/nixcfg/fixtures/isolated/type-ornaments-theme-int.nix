# Wrong type: ornaments.defaultTheme as an int.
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
    ornaments.defaultTheme = 1;
  };

  system.stateVersion = "2026.12";
}
