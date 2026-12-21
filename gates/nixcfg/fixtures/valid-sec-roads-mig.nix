# Valid security (factotum/RBAC), roads/enrollsrv/crlsync, discovery and migration options.
{ ... }:
{
  networking = {
    sysname = "sec01";
    domain = "acme.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
  };

  mesh.discover = {
    enable = true;
    autoMountDom = true;
    unhealthyAfterSec = 20;
    deadAfterSec = 300;
    softUnionMounts = true;
    meshScale = "2";
  };

  security.factotum = {
    vaultPath = "/cfg/r9/factotum.vault";
    vaultVersion = "v2";
    noiseIkV2.enable = true;
    autoReloadCrl = true;
    residentProfile = "mesh-authority";
    supervise = true;
  };

  security.rbac = {
    enable = true;
    policyPath = "/cfg/r9/rbac.policy";
    trustKeyPath = "/cfg/r9/rbac.trust.pub";
    membershipPath = "/cfg/r9/rbac.members";
  };

  services.roads = {
    enable = true;
    listenAddr = "tcp!*!17044";
    issuerUrl = "https://auth.acme.r9";
    storePath = "/cfg/r9/roads";
    crlPublishIntervalSec = 300;
  };

  services.enrollsrv = {
    enable = true;
    listenAddr = "tcp!*!17038";
    ticketStorePath = "/cfg/r9/enroll/tickets";
    certTtlHours = 720;
    offlineV2.enable = true;
  };

  services.crlsync = {
    enable = true;
    pollIntervalSec = 60;
    keyFile = "/adm/mesh/login.keys";
    sources = [ "/n/dom/acme.r9/revoked.roar" ];
    targetPath = "/cfg/r9/revoked.roar";
  };

  services.cpu.enable = true;
  services.cpu.migration = {
    enable = true;
    maxConcurrentIn = 4;
    listenAddr = "0.0.0.0:17039";
    mode = "live";
    maxPreCopyRounds = 4;
    stopAndCopyThresholdPages = 128;
    cutoverDeadlineMs = 1500;
    allowV3Principal = true;
    evacuateOnDrain = true;
  };

  system.stateVersion = "2026.12";
}
