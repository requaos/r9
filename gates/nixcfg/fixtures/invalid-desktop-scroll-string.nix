# input.scroll.linesPerStep string other than page -> E_DESKTOP_SCROLL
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
    input.scroll.linesPerStep = "Page";
  };

  system.stateVersion = "2026.12";
}
