{ ... }:
{
  imports = [ ./profiles/acme-common.nix ];

  networking = {
    sysname = "enroll01";
    interfaces.ether0.ipv4 = {
      address = "10.20.0.6/24";
      gateway = "10.20.0.1";
    };
  };

  mesh.authority = {
    enable = true;
    mode = "subordinate-enroll";
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    attenuatedGroups = [ "members" ];
  };

  services.dmz = {
    web.enable = true;
    enroll.enable = true;
    edge.enable = true;
  };
}
