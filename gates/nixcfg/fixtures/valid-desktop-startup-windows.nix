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
    startupWindows = [
      {
        command = "acme -a b";
        x = "left+0";
        y = "top+0";
        width = "100%";
        height = "full";
        label = "acme";
        workspace = 0;
      }
      {
        command = "rc";
        x = "center-100";
        y = "middle+50";
        width = "50%";
        height = "full-10";
        label = "term";
        workspace = 2;
      }
      {
        command = "stats";
        x = "right+16384";
        y = "bottom-16384";
        width = "full+16384";
        height = "1%";
        workspace = 4;
      }
      {
        command = "rc";
        x = -16384;
        y = 16384;
        width = 1;
        height = 16384;
      }
      {
        command = "rc";
        x = "0%";
        y = "100%";
        width = "1%";
        height = "100%";
        label = null;
        workspace = 64;
      }
    ];
  };

  system.stateVersion = "2026.12";
}
