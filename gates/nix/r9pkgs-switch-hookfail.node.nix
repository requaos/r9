# Failing-hook activation node for the r9pkgs switch gate (shared by both
# architectures): gen-0001 without activation hooks except the three scripts.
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
    budgetMiB = 128;
  };
  services.fossil.indexPartition = "#S/sdF0/data";
  services.cpu.migration = {
    enable = true;
    maxConcurrentIn = 2;
    listenAddr = "0.0.0.0:17039";
    mode = "sim";
    maxPreCopyRounds = 6;
    stopAndCopyThresholdPages = 128;
    cutoverDeadlineMs = 1500;
    evacuateOnDrain = true;
  };
  services.desktop.bar = {
    enable = false;
    position = "tl";
    separator = " | ";
    width = 240;
    dateFormat = "%H:%M";
    showSysstat = true;
    showSwap = false;
  };
  services.webfs = {
    enable = false;
    mountPoint = "/mnt/web";
    srvName = "webfs";
    userAgent = "r9-live/1.0";
    timeoutMs = 15000;
    maxRedirects = 8;
  };
  programs.git = {
    enable = true;
    geometricFactor = 4;
    packCacheMiB = 32;
    allowFullRepack = false;
    defaultBranch = "main";
    userName = "Glenda";
    userEmail = "glenda@r9.local";
  };
  time.timeZone = "America/New_York";
  system.activationScripts = {
    a-first = "echo HOOKLEG first";
    b-middle = "echo HOOKLEG middle; exit failed-on-purpose";
    c-last = "echo HOOKLEG last";
  };
  environment.variables = {
    R9_LIVE_GEN = "1";
    PATH = "/bin";
  };
  environment.systemPackages = with pkgs; [
    coreutils archivetools auxtools devtools doctools fstools nettools
    migd migctl r9-git stats bar paint vwhois webfs
  ];
  system.pkgIndex = "/cfg/r9/pkgs.idx";
  system.stateVersion = "2026.12";
}
