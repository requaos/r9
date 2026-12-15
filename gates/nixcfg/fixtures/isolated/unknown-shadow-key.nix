# Unknown option: effects.dropShadow.blur.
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
    effects.dropShadow.blur = 3;
  };

  system.stateVersion = "2026.12";
}
