# weight before bindings -> E_DESKTOP_FONT_WEIGHT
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
    shell.font.weight = "thin";
    input.mouse.bindings = [ "bad" ];
  };

  system.stateVersion = "2026.12";
}
