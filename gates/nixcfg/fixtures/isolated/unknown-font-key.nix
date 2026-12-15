# Unknown option: shell.font.style.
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
    shell.font.style = "italic";
  };

  system.stateVersion = "2026.12";
}
