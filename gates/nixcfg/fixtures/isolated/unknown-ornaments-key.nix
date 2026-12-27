# Unknown option: ornaments.sparkle.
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
    ornaments.sparkle = true;
  };

  system.stateVersion = "2026.12";
}
