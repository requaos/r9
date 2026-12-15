# binding conflict before chord timing -> E_DESKTOP_BINDING_CONFLICT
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
    input.mouse = { bindings = [ "left=button1" "left=cut" ]; chordWindowMs = 251; };
  };

  system.stateVersion = "2026.12";
}
