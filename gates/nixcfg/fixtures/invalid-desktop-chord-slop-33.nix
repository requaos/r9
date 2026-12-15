# input.mouse.chordSlopPx above 32 -> E_DESKTOP_CHORD_TIMING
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
    input.mouse.chordSlopPx = 33;
  };

  system.stateVersion = "2026.12";
}
