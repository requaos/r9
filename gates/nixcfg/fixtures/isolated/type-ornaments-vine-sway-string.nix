# Wrong type: ornaments.vineSway as a string.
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
    ornaments.vineSway = "yes";
  };

  system.stateVersion = "2026.12";
}
