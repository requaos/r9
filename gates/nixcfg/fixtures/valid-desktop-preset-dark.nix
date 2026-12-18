# Dark preset with a contained wallpaper.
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
    theme.preset = "dark";
    background = { image = "/lib/wall/night.jpg"; fit = "contain"; };
  };

  system.stateVersion = "2026.12";
}
