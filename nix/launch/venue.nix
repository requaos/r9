# The venue: the host-side description of the machine a configuration boots on.
# LB-3, wave-3-image-venue-launcher.md Task 2; the contract is
# docs/launch-base/README.md §2, "The venue".
#
# Host-side Nix only, never an r9 option: nothing here is mirrored in
# nix/modules/r9 or the Rust schema, so the parity gate's 100% rule does not
# reach it.  A configuration says WHAT boots; the venue says WHERE.
#
# A gate file under gates/nix/ is either a node module alone or
# { node = <node module>; venue = { ... these options ... }; }.  Today's R9_*
# environment overrides set the same fields (r9-vm maps them), so CI matrices
# keep working.
{ config, lib, ... }:

let
  inherit (lib) mkOption types;

  # An absolute path: a path, or text that starts with a slash.  (nixpkgs'
  # own `types.path` refuses a plain string that is not in the store, and a
  # root image is given at run time.)
  absolutePath = types.addCheck (types.either types.str types.path) (value: lib.hasPrefix "/" (toString value)) // {
    description = "absolute path";
  };
in
{
  options = {
    # --- the machine ---
    accel = mkOption {
      type = types.enum [ "tcg" "kvm" "hvf" ];
      default = "tcg";
      description = ''
        The accelerator. tcg runs anywhere and is the default: a gate's time
        is a TCG time unless it says otherwise. The KVM and HVF venues are
        the owner's passes (R9_ACCEL).
      '';
    };
    cpu = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        The CPU model. null chooses by accel and architecture: host under kvm
        and hvf; under tcg qemu64 on x86_64 and cortex-a72 on aarch64 (R9_CPU).
      '';
    };
    smp = mkOption {
      type = types.ints.positive;
      default = 2;
      description = "Virtual processors: every gate runs the two-CPU shape (R9_SMP).";
    };
    memory = mkOption {
      type = types.str;
      default = "1024M";
      description = "Guest memory, as QEMU spells it (R9_MEM).";
    };
    firmware = mkOption {
      type = types.nullOr (types.enum [ "bios" "uefi" "virt" "opensbi" ]);
      default = null;
      description = ''
        null: the configuration's boot.loader.firmware. R9_UEFI=1 sets uefi.
      '';
    };
    display = mkOption {
      type = types.str;
      default = "none";
      description = ''
        QEMU's -display. none is -nographic: the serial line on the
        launcher's stdio, where the prelude reads and types.
      '';
    };
    gpu = mkOption {
      type = types.enum [ "none" "2d" "gl" "venus" ];
      default = "none";
      description = ''
        none adds no GPU device. 2d is virtio-gpu-pci, the software device.
        gl and venus are virtio-gpu-gl-pci with blob=true (R9_GPU_DEVICE):
        venus adds venus=true, the shape T5's desktop smoke measured on
        x86_64; gl, without Venus, has not been booted by a gate yet.
      '';
    };
    gpuDisplay = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        The GPU's own -display when it differs from display (R9_GPU_DISPLAY):
        T5's egl-headless under a grab, gtk,gl=on under a window. null: the
        display.
      '';
    };
    gpuHostmem = mkOption {
      type = types.str;
      default = "256M";
      description = "The GL device's hostmem, as QEMU spells it (R9_GPU_HOSTMEM).";
    };
    gpuXres = mkOption {
      type = types.ints.positive;
      default = 1024;
      description = "The GPU device's xres (R9_XRES).";
    };
    gpuYres = mkOption {
      type = types.ints.positive;
      default = 768;
      description = "The GPU device's yres (R9_YRES).";
    };
    input = mkOption {
      type = types.bool;
      default = false;
      description = ''
        virtio-keyboard-pci and virtio-tablet-pci, the desktop's (T5). Input
        reaches the guest by QMP: the launcher posts the socket in the run
        directory.
      '';
    };
    sound = mkOption {
      type = types.bool;
      default = false;
      description = "virtio-sound-pci on the audioBackend audiodev, the desktop's (T5).";
    };
    audioBackend = mkOption {
      type = types.str;
      default = "none";
      description = ''
        QEMU's -audiodev driver for the sound device, with any driver
        options: `-audiodev <value>,id=snd0`.  none is the silent default;
        alsa, pa, pipewire, ... reach the host (R9_AUDIODEV).
      '';
    };
    network = mkOption {
      type = types.enum [ "user" "none" "slirp-hostfwd" "stream" "vde" "vmnet" ];
      default = "user";
      description = "NIC backend: user (slirp), none, slirp-hostfwd, stream (Unix socket L2), vde (vde_switch L2), or vmnet (socket_vmnet L2).";
    };
    netId = mkOption {
      type = types.str;
      default = "mesh0";
      description = "QEMU netdev id for multi-guest links.";
    };
    netServer = mkOption {
      type = types.bool;
      default = false;
      description = "For network = \"stream\": server=on when true, server=off when false.";
    };
    netMac = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Explicit guest NIC MAC address for L2 links.";
    };
    netHostfwd = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "For network = \"slirp-hostfwd\": QEMU user netdev hostfwd rule (e.g. tcp:127.0.0.1:@MESH_PORT@-:564).";
    };
    machine = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        null: q35 on x86_64; on aarch64 virt with the gic the accelerator
        wants — gic-version=2 under tcg, 3 under kvm and hvf.
      '';
    };
    kernelPackage = mkOption {
      type = types.nullOr absolutePath;
      default = null;
      description = ''
        A kernel package in place of the one boot.kernelProfile names.
      '';
    };
    initrd = mkOption {
      type = types.nullOr absolutePath;
      default = null;
      description = "null: the architecture's three-file boot-fossil.";
    };

    # --- what it boots ---
    rootImage = mkOption {
      type = types.nullOr absolutePath;
      default = null;
      description = ''
        The root disk. null: the image builder makes it from the
        configuration (LB-3 Task 1, r9Image).
      '';
    };
    rootInPlace = mkOption {
      type = types.bool;
      default = false;
      description = ''
        Boot venue.rootImage itself, writable, instead of a copy in the run
        directory; a missing rootImage is seeded from the image the plan
        builds.  The kept disk persists across launches.
      '';
    };
    blankRootMiB = mkOption {
      type = types.nullOr types.ints.positive;
      default = null;
      description = ''
        Size in MiB of a blank raw disk created at PCI slot 3 (#S/sdF0/data)
        when boot.root.method is paqfs and rootImage is null (e.g. an
        installer medium formatting a blank target disk).
      '';
    };
    stage2 = mkOption {
      type = types.nullOr absolutePath;
      default = null;
      description = ''
        Optional second-stage gate configuration booted after stage 1 against
        the slot-3 root disk stage 1 wrote (e.g. an installer medium rebooting
        onto its newly installed Fossil root with boot-fossil.paq).
      '';
    };
    bootstrap = mkOption {
      type = types.bool;
      default = true;
      description = ''
        The boot string names /rc/bin/r9-bootstrap, the launch base's root.
        false for a root the base does not serve: a paqfs root gets no
        bootstrap and prints nothing new.
      '';
    };
    imageBootstrap = mkOption {
      type = types.bool;
      default = false;
      description = ''
        What r9Image is asked: true leaves the root without gen-0001, so the
        guest bootstrap installs it on the first boot; false realizes
        gen-0001 on the host at image build.
      '';
    };
    baseManifest = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = ''
        The base tree manifest r9Image packs under the configuration; null
        lets r9Image choose by architecture and kernel profile.
      '';
    };
    installerMode = mkOption {
      type = types.nullOr (types.enum [ "none" "full" "tiny" ]);
      default = null;
      description = ''
        Factory installer packaging mode for r9Image: full (offline package
        set), tiny (network-only, remote signed R9PKG01 fetch), or none.
        null leaves r9Image's default (full for imageBootstrap images).
      '';
    };
    imageSizeMiB = mkOption {
      type = types.ints.positive;
      default = 1024;
      description = "The root Fossil image size r9Image packs (MiB).";
    };
    imageBudgetMiB = mkOption {
      type = types.ints.positive;
      default = 128;
      description = "The Fossil cache budget r9Image passes to mkfossil (MiB).";
    };
    imageIndexMiB = mkOption {
      type = types.ints.positive;
      default = 8;
      description = "The index disk size r9Image packs when the configuration names one (MiB).";
    };
    extraConfigs = mkOption {
      type = types.attrsOf (types.submodule {
        options = {
          module = mkOption {
            type = types.either types.path types.str;
            description = "The node module staged at this path.";
          };
          overrides = mkOption {
            type = types.listOf (types.submodule {
              options = {
                name = mkOption { type = types.str; };
                version = mkOption { type = types.str; };
                append = mkOption { type = types.str; default = ""; };
              };
            });
            default = [ ];
            description = "pkg-publish --override entries for this configuration's index.";
          };
        };
      });
      default = { };
      description = ''
        Extra configurations r9Image stages into the root (a path -> a node
        module), each wrapped with the publisher's real mesh.join.rootCaPub.
        A configuration naming a system.pkgIndex other than
        /cfg/r9/pkgs.idx gets its own signed index and blobs.
      '';
    };
    domain = mkOption {
      type = types.nullOr (types.attrsOf types.anything);
      default = null;
      description = ''
        A canonical mesh domain the launcher provisions for this single-guest
        plan (r9-vm): { enable = true; dom; user; uid; groups; clients = [ {
        role; name; user; uid; groups; } ]; }.  r9-vm mints the domain with the
        host meshsetup, invites the clients, stages the protected-profile and
        publication fixtures (driver-fixtures.sh stage) into the node's image
        at /mesh (the image is rebuilt with them as extraFiles), and the node's
        activation reads /mesh for its certified services.  null: nothing.
      '';
    };
    extraFiles = mkOption {
      type = types.attrsOf (types.either (types.either types.path types.str)
        (types.submodule {
          options = {
            content = mkOption { type = types.str; default = ""; };
            size = mkOption { type = types.nullOr types.ints.unsigned; default = null; };
            mode = mkOption { type = types.str; default = "0644"; };
          };
        }));
      default = { };
      description = ''
        Extra files r9Image stages into the root (destination path -> a
        file path, content string, or { content ? ""; size ? null; mode ? "0644"; }).
        Content may use @ROOT_CA_PUB@, @OBJTYPE@, @ARCH@ and
        @SCORE:<index>:<package>@ tokens.
      '';
    };
    r9Config = mkOption {
      type = types.str;
      default = "/cfg/r9/configuration.nix";
      description = "The configuration the bootstrap installs a generation from, on the root.";
    };
    persistRoot = mkOption {
      type = types.bool;
      default = false;
      description = ''
        The boots of one run share one root disk, written: the image is
        copied once. The default gives every boot a fresh copy.
      '';
    };
    disks = mkOption {
      type = types.listOf (types.submodule {
        options = {
          image = mkOption {
            type = types.nullOr absolutePath;
            default = null;
            description = "The disk image (null when size creates a sparse raw disk).";
          };
          size = mkOption {
            type = types.nullOr types.str;
            default = null;
            description = "Sparse raw disk size for truncate -s (e.g. \"64M\", \"128M\", \"300T\") when image is null.";
          };
          device = mkOption {
            type = types.enum [ "virtio-blk-pci-non-transitional" "virtio-blk-pci" ];
            default = "virtio-blk-pci-non-transitional";
            description = "The QEMU virtio-blk PCI device model for this data disk.";
          };
          persist = mkOption {
            type = types.bool;
            default = false;
            description = "The boots of one run share one copy of it.";
          };
          inPlace = mkOption {
            type = types.bool;
            default = false;
            description = "Attach image directly without copying into the run directory (for huge pre-made sparse files).";
          };
        };
      });
      default = [ ];
      description = "Data disks, at PCI slots 4 and up: #S/sdF1/data, then sdF2.";
    };

    # --- how it is driven ---
    series = mkOption {
      type = types.str;
      description = ''
        The gate's name: the capture directory (target/gates/<series>/), the
        capture files (<series>-boot<N>.log) and the run tag.
      '';
    };
    driver = mkOption {
      type = types.nullOr absolutePath;
      default = null;
      description = ''
        The series' tail, expect source: what the prelude hands over to once
        the boot's common stages are done. null: the boot ends at the
        activation's line and the capture's checks alone decide it.
      '';
    };
    boots = mkOption {
      type = types.ints.positive;
      default = 1;
      description = "How many boots one run makes over the root.";
    };
    passMarker = mkOption {
      type = types.str;
      default = "R9-VM-PASS";
      description = ''
        The line the launcher prints when every boot passed. A gate that
        moves keeps the marker it has (R9PKGS-SWITCH-X64-PASS, ...): no pass
        marker changes.
      '';
    };
    stageTimeout = mkOption {
      type = types.ints.positive;
      default = 900;
      description = "Seconds one stage may take: TCG scale, as every gate's drivers size it.";
    };
    qemuArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Extra QEMU arguments, last (R9_QEMU_ARGV).";
    };
    kernelParams = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = ''
        Extra tokens on the boot string, after the configuration's
        boot.kernelParams (R9_ISO_APPEND). Each opens a pair, so each carries
        an = that is not its first character.
      '';
    };
    require = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = ''
        Exact strings, each of which must be in the capture before the boot
        may pass (R9_REQUIRE, |-separated).
      '';
    };
    env = mkOption {
      type = types.attrsOf types.str;
      default = { };
      description = "Extra environment variables exported to the expect driver (placeholders expanded by r9-vm).";
    };
    matchMax = mkOption {
      type = types.ints.positive;
      default = 262144;
      description = "Expect match_max buffer size.";
    };
    captureName = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Optional capture filename under gateOut (default: <series>-boot<N>.log).";
    };
    nodeTag = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Optional suffix appended to QEMU -name (@RUN_TAG@-<nodeTag>).";
    };
  };
}
