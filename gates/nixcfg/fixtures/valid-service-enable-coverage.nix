# Exercises remaining service enable toggles: GPU infer daemon, UPAS SMTP,
# audio export sink/mux and ccAgent always.
{ ... }:
{
  networking = {
    sysname = "fullsvc";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services = {
    gpu = {
      enable = true;
      headless = true;
      inferDaemon.enable = true;
    };
    audio = {
      enable = true;
      exportSink = true;
      mux.enable = true;
    };
    upas = {
      enable = true;
      imap = {
        enable = true;
        listenAddr = "tcp!*!143";
      };
      smtp.enable = true;
    };
    ccAgent.enable = "always";
  };

  system.stateVersion = "2026.12";
}
