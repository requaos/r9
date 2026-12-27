# x86_64 Rio living-window ornaments QEMU gate: four labeled stationary
# windows exercising all four ornament themes, then move/resize/hide and a
# disabled classic control boot.  Headless virtio-gpu 2D venue (no GTK/Xvfb);
# QMP screendumps and the guest /dev/screen image carry the framebuffer
# evidence.  This is QEMU CPU-path evidence only, not physical display proof.
{
  node = ./ornaments-x64-node.nix;

  venue = {
    series = "rio-living-window-ornaments-x64";
    passMarker = "RIO-ORNAMENTS-X64-PASS";
    boots = 2;
    persistRoot = true;
    stageTimeout = 900;

    firmware = "bios";
    display = "none";
    gpu = "2d";
    gpuXres = 1024;
    gpuYres = 768;
    input = true;
    sound = true;
    # Keep the default VGA out of the headless console so QMP screendump and
    # the kernel's 2D scanout are the same virtio-gpu surface.
    qemuArgs = [ "-vga" "none" ];

    imageBootstrap = false;
    baseManifest = "desktop-base";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    kernelParams = [ "gpu_res=1024x768" "desktop_autologin=1" ];

    driver = ../x86_64/ornament-x64.tail;

    extraFiles = {
      "cfg/r9/ornament-gate.rc" = {
        content = builtins.readFile ./ornament-gate.rc;
        mode = "0755";
      };
      "cfg/r9/ornament-classic.cfg" = ./ornament-classic.cfg;
    };
  };
}
