# The gfx05 GL-grab gate (plan 14-02's T7): the frame's triangle in a rio
# window on the GL device, read off the GTK window under an Xvfb the
# wrapper owns (gates/x86_64/gfx05-x64-window.sh — a screendump cannot read
# a GL device, and without -nodefaults the GTK window shows the VGA
# console, not the virtio-gpu scanout).
#
#   gates/x86_64/gfx05-x64-window.sh hook   nix run .#r9-vm -- gates/nix/gfx05-x64.nix --set venue.accel=kvm
#   gates/x86_64/gfx05-x64-window.sh software nix run .#r9-vm -- gates/nix/gfx05-x64.nix --set venue.accel=kvm
#
# The present mode (hook, the protocol's; software, the control) is
# GFX05_WINDOW_MODE, set by the wrapper; one gate file serves both.  accel
# is the venue's (tcg) here: the proof passes --set venue.accel=kvm, and
# tcg must work too — a gate's time is a TCG time unless it says otherwise.
#
# The tail takes four grabs of the window during the 6 s hold and the pixel
# reader (gates/x86_64/gfx05-x64-count.py, beside the tail in the store)
# refuses a grab that does not hold the triangle's pixels at the window's
# place.
{
  node = ./gfx05-x64-node.nix;
  venue = {
    series = "gfx05-x64";
    passMarker = "GFX05-X64-PASS";
    boots = 1;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 512;
    imageBudgetMiB = 128;
    memory = "1024M";
    gpu = "venus";
    gpuDisplay = "gtk,gl=on";
    gpuHostmem = "256M";
    input = true;
    # The desktop kernel's device set whole: without the sound device its
    # audio boot check prints FAIL in a green gate's capture.
    sound = true;
    qemuArgs = [ "-nodefaults" ];
    driver = ../x86_64/gfx05-x64.tail;

    # The window shell's hook (the rig's rcmain-hook.py, as the gate stages
    # it): a shell that rio started with rio_window_shell=1 in its
    # environment runs $rio_window_prog $rio_window_args first, its lines to
    # the console.  Inserted before the interactive loop's line of the
    # fixture rcmain the chain tree stages.  The destination is the stage's
    # root-relative path — the image builder refuses a leading slash.
    extraFiles."rc/lib/rcmain" = let
      rcmain = builtins.readFile ../../xtask/fixtures/root/rc/lib/rcmain;
      hook = "\t# gfx05-x64 gate: a window's shell that rio started with the\n"
        + "\t# marker in its environment runs one program first, its lines to\n"
        + "\t# the console.\n"
        + "\tif(~ $#rio_window_shell 1){\n"
        + "\t\trio_window_shell=()\n"
        + "\t\t$rio_window_prog $rio_window_args > '#c/cons' >[2=1]\n"
        + "\t}\n";
      at = "\n\t. -i '#d/0'";
      hooked = builtins.replaceStrings [ at ] [ "\n${hook}\t. -i '#d/0'" ] rcmain;
    in
      if hooked == rcmain
      then throw "gfx05-x64.nix: the fixture rcmain has no interactive loop line for the window shell hook"
      else hooked;
  };
}
