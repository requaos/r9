# background.color with five hex digits -> E_DESKTOP_COLOR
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
    background.color = "#12345";
  };

  system.stateVersion = "2026.12";
}
