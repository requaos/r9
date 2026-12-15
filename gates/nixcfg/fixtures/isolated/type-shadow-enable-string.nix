# Wrong type: effects.dropShadow.enable as a string.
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
    effects.dropShadow.enable = "yes";
  };

  system.stateVersion = "2026.12";
}
