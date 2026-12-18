# Plan 9 font face with an explicit pixel size and page scrolling.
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
    shell.font = { source = "plan9"; path = "/lib/font/mono/regular.font"; size = 18; antialias = true; };
    input.scroll = { linesPerStep = "page"; followsPointer = false; };
  };

  system.stateVersion = "2026.12";
}
