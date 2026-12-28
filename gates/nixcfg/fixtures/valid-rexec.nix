# Canonical protected-profile rexec service: complete public configuration, no secrets.
{ ... }:
{
  networking = {
    sysname = "rexec01";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.rexec = {
    enable = true;
    listenAddr = "tcp!*!17009";
    service = "rexec";
    dom = "acme.r9";
    user = "rexecsvc";
    uid = "18446744073709551615";
    profile = "rexec";
    rpc = "/mnt/factotum/rpc";
    publication = "/n/dom/acme.r9/publication";
    receipt = "/n/dom/acme.r9/publication/current.ack";
    witness = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    nodeDigest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    epochFloor = 7;
  };

  system.stateVersion = "2026.12";
}
