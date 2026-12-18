# Wrong type: input.mouse.bindings as a bare string.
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
    input.mouse.bindings = "left=button1";
  };

  system.stateVersion = "2026.12";
}
