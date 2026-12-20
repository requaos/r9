# gates/nix/smoke-x64-chain.nix — the x86_64 smoke gate's CHAIN leg: the
# chain manifest's tree on a Fossil root, terminal service (LB-4 Step 1).
# Driven interactively by gates/x86_64/smoke-x64-chain.tail once the
# prelude's common stages are done.  bootstrap = false: no boot string
# beyond the Fossil root's, as the retired chain ISO booted — gen-0001 is
# realized on the host and activated by termrc's boot-activate.
{
  node = ./smoke-x64-chain-node.nix;
  venue = {
    series = "smoke-r9-x64";
    passMarker = "SMOKE-R9-X64-CHAIN-PASS";
    boots = 1;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "1024M";
    driver = ../x86_64/smoke-x64-chain.tail;
  };
}
