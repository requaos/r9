# background.image: bare root is shorter than 2 bytes -> E_DESKTOP_PATH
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
    background.image = "/";
  };

  system.stateVersion = "2026.12";
}
