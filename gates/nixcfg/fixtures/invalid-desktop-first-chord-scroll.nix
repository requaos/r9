# chord timing before scroll -> E_DESKTOP_CHORD_TIMING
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
    input.mouse.chordSlopPx = -1;
    input.scroll.linesPerStep = 0;
  };

  system.stateVersion = "2026.12";
}
