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
      { command = "w0"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w1"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w2"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w3"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w4"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w5"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w6"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w7"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w8"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w9"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w10"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w11"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w12"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w13"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w14"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w15"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w16"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w17"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w18"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w19"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w20"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w21"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w22"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w23"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w24"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w25"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w26"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w27"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w28"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w29"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w30"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w31"; x = 0; y = 0; width = 1; height = 1; }
      { command = "w32"; x = 0; y = 0; width = 1; height = 1; }
    ];
  };

  system.stateVersion = "2026.12";
}
