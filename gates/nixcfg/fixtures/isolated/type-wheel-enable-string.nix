# Wrong type: input.scroll.wheel.enable as a string.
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
    input.scroll.wheel.enable = "false";
  };

  system.stateVersion = "2026.12";
}
