# Networking, time synchronization and global environment configuration.
{ ... }:
{
  networking = {
    sysname = "net01";
    domain = "acme.r9";
    nameservers = [ "10.20.0.2" "fec0::2" ];
    dhcp.enable = false;
    ipv6.slaac = true;
    ndb.extraLines = [ "sys=net01" ];
  };

  mesh.authority.enable = true;

  time = {
    timeZone = "America/New_York";
    ntp = {
      enable = true;
      servers = [ "10.20.0.2" "pool.ntp.org" ];
    };
  };

  environment = {
    variables = {
      R9_PROFILE = "prod";
      PATH = "/bin";
    };
    namespace.extraBinds = [ "bind -b /usr /n/usr" ];
  };

  system.stateVersion = "2026.12";
}
