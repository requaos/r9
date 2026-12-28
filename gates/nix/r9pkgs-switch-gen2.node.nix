# Gen-0002 node for the r9pkgs switch gate (shared by both architectures).
{ config, lib, pkgs, ... }:
{
  networking = { sysname = "pkg01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "407d5c8efdc7d22ae6827ca549edd1434bb9def736751f856d45ce68f26c00ea";
    enrollmentMethod = "offline-bundle";
    bundleFile = "/cfg/r9/join.r9join"; # canonical R9ENROL\0; QR at /cfg/r9/join.r9qr
  };
  boot.nvram = {
    partition = "/cfg/r9/r9nvram";
    unlockPolicy = "platform-seed";
  };
  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 256;
  };
  services.fossil.indexPartition = "#S/sdF0/data";
  services.cpu.migration = {
    enable = true;
    maxConcurrentIn = 4;
    listenAddr = "0.0.0.0:17039";
    mode = "live";
    maxPreCopyRounds = 8;
    stopAndCopyThresholdPages = 256;
    cutoverDeadlineMs = 2000;
    evacuateOnDrain = true;
  };
  services.desktop.bar = {
    enable = false;
    position = "tr";
    separator = " | ";
    width = 300;
    dateFormat = "%H:%M";
    showSysstat = true;
    showSwap = true;
  };
  services.webfs = {
    enable = false;
    mountPoint = "/mnt/web";
    srvName = "webfs";
    userAgent = "r9-live/2.0";
    timeoutMs = 30000;
    maxRedirects = 4;
  };
  programs.git = {
    enable = true;
    geometricFactor = 8;
    packCacheMiB = 64;
    allowFullRepack = false;
    defaultBranch = "main";
    userName = "Glenda";
    userEmail = "glenda@r9.local";
  };
  time.timeZone = "UTC";
  boot.preActivationCommands = [ "echo LB1-HOOK pre" ];
  system.activationScripts = {
    net = "echo LB1-HOOK script-net";
    say = "echo LB1-HOOK script-say";
  };
  boot.postBootCommands = [ "echo LB1-HOOK post" ];
  environment.variables = {
    R9_LIVE_GEN = "2";
    PATH = "/bin";
  };
  environment.systemPackages = with pkgs; [
    coreutils archivetools auxtools devtools doctools fstools nettools
    migd migctl r9-git stats bar vwhois webfs clock
  ];
  system.pkgIndex = "/cfg/r9/pkgs-gen2.idx";
  system.stateVersion = "2026.12";
}
