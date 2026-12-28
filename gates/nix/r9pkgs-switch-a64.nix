# gates/nix/r9pkgs-switch-a64.nix — the aarch64 r9pkgs switch gate: its
# gen-0001 node and venue.
{
  node = ./r9pkgs-switch-a64-node.nix;

  venue = {
    imageBootstrap = true;
    installerMode = "none";
    r9Config = "/cfg/r9/configuration-gen1.nix";

    series = "r9pkgs-switch-r9";
    passMarker = "R9PKGS-SWITCH-PASS";
    boots = 3;
    persistRoot = true;
    driver = ../aarch64/r9pkgs-switch-a64.tail;

    machine = "virt,gic-version=3";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;

    extraConfigs = {
      "cfg/r9/configuration-gen1.nix" = { module = ./r9pkgs-switch-a64-node.nix; };
      "cfg/r9/configuration-gen2.nix" = {
        module = ./r9pkgs-switch-gen2.node.nix;
        overrides = [
          {
            name = "bar";
            version = "0.2.0";
            append = "\nr9pkgs gen2 Venti score variant\n";
          }
        ];
      };
      "cfg/r9/configuration-hookfail.nix" = { module = ./r9pkgs-switch-hookfail.node.nix; };
    };

    extraFiles = {
      "cfg/r9/check-gen1.rc" = ./r9pkgs-switch/check-gen1.rc;
      "cfg/r9/check-gen2.rc" = ./r9pkgs-switch/check-gen2.rc;
      "cfg/r9/check-test.rc" = ./r9pkgs-switch/check-test.rc;
      "cfg/r9/check-rollback.rc" = ./r9pkgs-switch/check-rollback.rc;
      "cfg/r9/check-reboot.rc" = ./r9pkgs-switch/check-reboot.rc;
      "cfg/r9/check-hookfail.rc" = ./r9pkgs-switch/check-hookfail.rc;
      "lib/face/.dict" = "#e/site/glenda glenda.face\n";
      "dev/platformseed" = "0123456789abcdef0123456789abcdef";
      "dev/random" = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
      "cfg/r9/join.r9join" = ./r9pkgs-switch/join.r9join;
      "cfg/r9/join.r9qr" = ./r9pkgs-switch/join.r9qr;
      "cfg/r9/r9nvram" = { size = 4194304; };
    };
  };
}
