# gates/nix/desktop-appearance-x64.nix — live appearance switch/rollback
# evidence on the x86_64 KVM desktop venue (gates/nix/desktop-x64.nix's node
# and GL/Venus GTK venue, prebuilt root image for a fast boot).
{
  node = ./desktop-appearance-base-node.nix;

  venue = {
    accel = "kvm";
    firmware = "bios";
    gpu = "venus";
    gpuDisplay = "gtk,gl=on";
    qemuArgs = [ "-nodefaults" ];
    input = true;
    sound = true;

    imageBootstrap = false;
    baseManifest = "desktop-base";
    boots = 1;

    series = "rio-appearance";
    passMarker = "RIO-APPEARANCE-PASS";
    driver = ../x86_64/desktop-appearance-x64.tail;

    extraConfigs = {
      "cfg/r9/m.nix" = { module = ./desktop-appearance-modern-node.nix; };
      "cfg/r9/p.nix" = { module = ./desktop-appearance-modern-3d-node.nix; };
    };
  };
}
