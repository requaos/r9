# Wrong type: ornaments.enable as a string.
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
    ornaments.enable = "true";
  };

  system.stateVersion = "2026.12";
}
