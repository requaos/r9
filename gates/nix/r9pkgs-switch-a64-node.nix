# Gen-0001 node for the aarch64 r9pkgs switch gate.
{ config, lib, pkgs, ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";

  networking = { sysname = "pkg01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "407d5c8efdc7d22ae6827ca549edd1434bb9def736751f856d45ce68f26c00ea";
    # No enrollment material is staged in this gate (a test-domain join
    # config: install makes gen-0001 without key genesis).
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
  boot.preActivationCommands = [
    "echo LB1-HOOK pre"
    "bind -a '#l' /net"
    "bind -a '#I' /net"
    "/bin/ip/ipconfig ether /net/ether0 add 10.0.2.15 255.255.255.0 10.0.2.2"
  ];
  system.activationScripts = {
    net = "echo LB1-HOOK script-net";
    say = "echo LB1-HOOK script-say";
  };
  boot.postBootCommands = [ "echo LB1-HOOK post" ];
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
