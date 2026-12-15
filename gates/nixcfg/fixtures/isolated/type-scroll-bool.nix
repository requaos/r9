# Wrong type: input.scroll.linesPerStep as a boolean.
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
    input.scroll.linesPerStep = true;
  };

  system.stateVersion = "2026.12";
}
