# r9-vm, the launcher (LB-3, wave-3-image-venue-launcher.md Task 2): one
# script that evaluates a configuration's launch plan on the host, writes it
# to a run directory, composes what the firmware loads, and drives each boot
# with the prelude.  The script is nix/launch/r9-vm.sh.
#
# The plan is composed in Nix (nix/launch/plan.nix) and evaluated at run time
# with the flake's own nixpkgs lib: a configuration is a run-time argument,
# so it cannot be evaluated when the app is built.
#
# The supply is the flake's own, by NAME: the kernel of a profile, the
# boot-fossil initrd of an architecture and the ISO builder are attributes of
# its packages.  The plan takes the flake itself at run time — the one in the
# working directory — so a package's store path is a string the plan carries
# unbuilt, and the launcher builds, by attribute, what the plan names and
# nothing else.  The launcher's own closure carries no kernel: a gate through
# it builds the one kernel it boots, as a gate's own app does.  (The whole
# supply in the closure built seven kernels and two initrds before the first
# boot, on every host and for every configuration: 2026-12-19.)
{ pkgs, lib
, nixDir            # the flake's nix/ tree, as a store path: the modules, the venue, the plan
, nixpkgsSource     # the flake's nixpkgs input, as a store path: its lib at run time
, hostSystem
}:

let
  inherit (lib) optionalString;

  # Darwin's stock QEMU has no Cocoa GLES/Venus: the flake's qemu-virgl
  # wraps the pinned build with ANGLE/Metal and virglrenderer.
  qemuPkg =
    if pkgs.stdenv.hostPlatform.isDarwin
    then import ../qemu-virgl.nix { inherit pkgs lib; }
    else pkgs.qemu;
  qemuBin = arch:
    if pkgs.stdenv.hostPlatform.isDarwin
    then "${qemuPkg}/bin/qemu-system-${arch}"
    else "qemu-system-${arch}";

  planEntry = pkgs.writeText "r9-launch-plan.nix" ''
    lib: flake:
    let
      packages = flake.packages."${hostSystem}";
      # A package of the flake: attr, the attribute the launcher builds it by,
      # and package, its store path as a string — unbuilt until a plan names it.
      supply = name: { attr = name; package = packages.''${name}.outPath; };
      # A kernel package and the ELF it carries.
      kernel = name: elf: (supply name) // { inherit elf; };
      virtKernel = (supply "kernel-virt") // {
        elf = "kernel-virt.elf";
        dtb2 = "aarch64/lib/virt-gicv2.dtb";
        dtb3 = "aarch64/lib/virt-gicv3.dtb";
      };
    in
    import ${./plan.nix} { inherit lib; } {
      supply = {
        nixDir = ${nixDir};
        hostSystem = "${hostSystem}";
        r9Image = flake.r9Image."${hostSystem}";
        qemu = {
          x86_64 = "${qemuBin "x86_64"}";
          aarch64 = "${qemuBin "aarch64"}";
        };
        ${optionalString (hostSystem == "x86_64-linux") "isoBuilder = (supply \"iso-builder\") // { bin = \"bin/r9-iso-builder\"; };\n    ovmf = \"${pkgs.OVMF.fd}/FV/OVMF.fd\";"}
        kernels = {
          x86_64 = {
            q35 = kernel "kernel-x64" "kernel-x64.elf";
            q35churnshell = kernel "kernel-x64" "kernel-x64.elf";
            "q35-release" = kernel "kernel-x64-release" "kernel-x64.elf";
            q35desktop = kernel "kernel-q35-desktop-release" "kernel-q35-desktop.elf";
          };
          aarch64 = {
            virt = virtKernel;
            virtshell = virtKernel;
            "virt-release" = virtKernel // (supply "kernel-virt-release");
            virtdesktop = virtKernel // (supply "kernel-virt-desktop-release");
            virtdesktop-debug = virtKernel // (supply "kernel-virt-desktop-debug");
            virtcpu = virtKernel // (supply "kernel-virt-cpu");
          };
        };
        initrds = {
          x86_64 = supply "initrd-fossil-x64";
          aarch64 = supply "initrd-fossil-a64";
        };
        installInitrds = {
          x86_64 = supply "initrd-install-x64";
          aarch64 = supply "initrd-install-a64";
        };
        domctl = supply "domctl";
        meshsetup = supply "meshsetup";
      };
    } {
      file = builtins.getEnv "R9_VM_FILE";
      arch = let a = builtins.getEnv "R9_VM_ARCH"; in if a == "null" then null else a;
      overrides = builtins.fromJSON (builtins.getEnv "R9_VM_OVERRIDES");
      extraKernelParams = builtins.fromJSON (builtins.getEnv "R9_VM_EXTRA");
      require = builtins.fromJSON (builtins.getEnv "R9_VM_REQUIRE");
    }
  '';
in
pkgs.writeShellApplication {
  name = "r9-vm";
  runtimeInputs = [
    pkgs.bash
    pkgs.coreutils
    pkgs.diffutils
    pkgs.gnugrep
    pkgs.gnused
    pkgs.jq
    pkgs.nix
    pkgs.expect
    pkgs.dtc
    qemuPkg
    pkgs.procps
    pkgs.vde2
  ] ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
    pkgs.socket-vmnet
  ];
  text = ''
    export R9_LAUNCH_PLAN=${planEntry}
    export R9_LAUNCH_LIB=${nixpkgsSource}/lib
    export R9_LAUNCH_PRELUDE=${./prelude.expect}
    export R9_LAUNCH_VDE_SWITCH="${pkgs.vde2}/bin/vde_switch"
    ${optionalString pkgs.stdenv.hostPlatform.isDarwin ''export R9_LAUNCH_SOCKET_VMNET_CLIENT="${pkgs.socket-vmnet}/bin/socket_vmnet_client"''}
    ${builtins.readFile ./r9-vm.sh}
  '';
}
