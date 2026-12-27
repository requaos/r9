# Wrong type: ornaments.pillarFade as an int.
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
    ornaments.pillarFade = 2;
  };

  system.stateVersion = "2026.12";
}
