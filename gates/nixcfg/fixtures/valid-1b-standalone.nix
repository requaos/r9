{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
    rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
  };

  services = {
    venti = {
      enable = true;
      arenas = [ "/dev/nvme0n1/arenas0" ];
      index = [ "/dev/nvme0n1/isect0" ];
    };
    fossil = {
      enable = true;
      partition = "/dev/nvme0n1/fossil";
    };
    cpu.enable = true;
    gpu.enable = true;
    desktop.enable = true;
    r9sl.enable = true;
  };

  system.stateVersion = "2026.12";
}
