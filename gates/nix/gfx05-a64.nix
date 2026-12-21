# gates/nix/gfx05-a64.nix — the aarch64 GFX-05 gate: Venus on qemu-virgl's
# Cocoa/Metal display, read back through #G and drawn into the scanout.
{
  node = ./gfx05-a64-node.nix;

  venue = {
    series = "gfx05-a64";
    passMarker = "GFX05-A64-PASS";
    boots = 1;
    stageTimeout = 600;
    driver = ../aarch64/gfx05-a64.tail;

    machine = "virt,gic-version=3";
    accel = "hvf";
    cpu = "host";
    smp = 2;
    memory = "1024M";
    gpu = "venus";
    gpuDisplay = "cocoa,gl=es";
    input = true;
    sound = true;
    network = "none";
  };
}
