# The launch base's activation (LB-1): every hook option set, with one
# script's text running over two lines and one name carrying a dot.
{ ... }:
{
  networking = {
    sysname = "hook01";
    domain = "glenda.r9";
  };

  mesh.authority.enable = true;

  boot = {
    preActivationCommands = [
      "bind -a '#l' /net"
      "bind -a '#I' /net"
    ];
    postBootCommands = [ "echo hook01 up" ];
    kernelProfile = "virtcpu";
    service = "cpu";
  };

  system = {
    activationScripts = {
      motd = "echo welcome to hook01\ntrue";
      "late.sweep" = "sweep -q";
    };
    activationContinueOnError = [
      "boot.postBootCommands"
      "system.activationScripts/late.sweep"
    ];
    stateVersion = "2026.12";
  };
}
