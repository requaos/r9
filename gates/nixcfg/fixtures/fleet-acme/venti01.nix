{ ... }:
{
  imports = [ ./profiles/acme-common.nix ];

  networking = {
    sysname = "venti01";
    interfaces.ether0.ipv4 = {
      address = "10.20.0.3/24";
      gateway = "10.20.0.1";
    };
  };

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    requestedGroups = [ "storage" ];
  };

  services.venti = {
    enable = true;
    arenas = [ "/dev/nvme0n1/arenas0" ];
    index = [ "/dev/nvme0n1/isect0" ];
  };
}
