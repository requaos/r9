# Wrong type: background.image as a Nix path literal.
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
    background.image = /lib/wall/shore.png;
  };

  system.stateVersion = "2026.12";
}
