# gates/nix/boot-r9-x64.nix — the x86_64 boot gate: the chain manifest's
# tree on a Fossil root, terminal service.  The retired script booted an
# interactive QEMU to the prompt; the prelude handles the boot stages and
# the tail checks the activation's ready line and the shell prompt.
{
  node = ./boot-r9-x64-node.nix;
  venue = {
    series = "boot-r9-x64";
    boots = 1;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "1024M";
    driver = ../x86_64/boot-r9-x64.tail;
  };
}
