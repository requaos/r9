# Light preset, solid backdrop, legacy fit alias.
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
    theme.preset = "light";
    theme.colors.desktop = "#334455";
    background.fit = "fit";
  };

  system.stateVersion = "2026.12";
}
