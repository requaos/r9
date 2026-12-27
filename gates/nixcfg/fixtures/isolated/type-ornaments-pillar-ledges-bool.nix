# Wrong type: ornaments.pillarLedges as a bool.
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
    ornaments.pillarLedges = false;
  };

  system.stateVersion = "2026.12";
}
