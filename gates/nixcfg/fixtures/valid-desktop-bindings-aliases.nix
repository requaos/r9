# Every target spelling and every modifier.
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
    input.mouse.bindings = [
      "ctrl+alt+shift+meta+left+middle+right=button1+button2+button3"
      "ctrl+alt+shift+left+middle+right=button1+button2"
      "ctrl+alt+meta+left+middle+right=button1+button3"
      "ctrl+alt+left+middle+right=button1"
      "ctrl+shift+meta+left+middle+right=button2+button3"
      "ctrl+shift+left+middle+right=button2"
      "ctrl+meta+left+middle+right=button3"
      "ctrl+left+middle+right=middle"
      "alt+shift+meta+left+middle+right=exec"
      "alt+shift+left+middle+right=plumb"
      "alt+meta+left+middle+right=cut"
      "alt+left+middle+right=snarf"
      "shift+meta+left+middle+right=paste"
    ];
  };

  system.stateVersion = "2026.12";
}
