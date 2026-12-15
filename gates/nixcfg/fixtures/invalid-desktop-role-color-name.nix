# theme.colors.cursor as a colour name -> E_DESKTOP_COLOR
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
    theme.colors.cursor = "red";
  };

  system.stateVersion = "2026.12";
}
