# Desktop sub-services (bar/plumber/fbcons), audio.mux, webfs, upas and chat.
{ ... }:
{
  networking = {
    sysname = "deskapps";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    bar = {
      enable = true;
      position = "tl";
      separator = " | ";
      width = 320;
      dateFormat = "%H:%M";
      showSysstat = true;
      showSwap = false;
    };
    plumber = {
      enable = true;
      enableR9Enroll = true;
      rulesFiles = [ "/sys/lib/plumb/basic" "/usr/glenda/lib/plumb.extra" ];
      extraRules = [ "type text -> plumb /bin/cat" ];
    };
    fbcons = {
      enable = true;
      font = "/lib/font/bit/lucm/unicode.9x16.font";
    };
  };

  services.audio.mux = {
    enable = true;
    sampleRate = 48000;
    channels = 2;
    bufferMs = 20;
  };

  services.webfs = {
    enable = true;
    mountPoint = "/mnt/web";
    srvName = "webfs";
    userAgent = "r9-webfs/1.0";
    timeoutMs = 30000;
    maxRedirects = 10;
  };

  services.upas = {
    enable = true;
    maildir = "/mail/box";
    faceDict = "/lib/face/.dict";
    imap = {
      enable = true;
      listenAddr = "tcp!*!143";
    };
    smtp.enable = false;
  };

  services.chat = {
    enable = true;
    srvName = "chat";
  };

  system.stateVersion = "2026.12";
}
