# Unknown option: input.keyboard.repeatMs.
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
    input.keyboard.repeatMs = 30;
  };

  system.stateVersion = "2026.12";
}
