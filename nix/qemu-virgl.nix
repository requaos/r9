# nix/qemu-virgl.nix — macOS (aarch64-darwin) QEMU 11.1.2 with native
# `-display cocoa,gl=es`, ANGLE (Metal), virglrenderer 1.3.0 (VirGL + Venus),
# and MoltenVK.
#
# Built on top of nixpkgs' pinned upstream QEMU 11.1.2, virglrenderer 1.3.0,
# prebuilt ANGLE 7258, and MoltenVK 1.4.2, applying the pinned UTM / Odaki
# macOS Cocoa GL + Metal + Venus patch series.
{
  lib,
  pkgs,
  hostCpuTargets ? [
    "aarch64-softmmu"
    "x86_64-softmmu"
  ],
}:

assert lib.assertMsg pkgs.stdenv.hostPlatform.isDarwin
  "nix/qemu-virgl.nix is only for Darwin hosts (Linux nixpkgs pkgs.qemu already enables OpenGL/VirGL/Venus)";

let
  epoxyPatches = pkgs.fetchFromGitHub {
    owner = "startergo";
    repo = "homebrew-libepoxy";
    tag = "v1.0.5";
    hash = "sha256-ij1AUyhzmTqjNcMDtwH5U8npAmhcfubC8sMk+eGEX+A=";
  };

  virglPatches = pkgs.fetchFromGitHub {
    owner = "startergo";
    repo = "homebrew-virglrenderer";
    tag = "v1.0.45";
    hash = "sha256-f/xDepBkzoVClN9c6dUsPsqpOOeSR3W476JWg/6LpNI=";
  };

  qemuPatches = pkgs.fetchFromGitHub {
    owner = "startergo";
    repo = "homebrew-qemu-virgl-kosmickrisp";
    tag = "v1.0.30";
    hash = "sha256-K/qLcgLTVBZtgNiwGxuJfH7z2RuE8s8uyEsBsbXJt0E=";
  };

  # Wrap nixpkgs' cached ANGLE (Metal backend) with standard egl/glesv2/glesv1_cm
  # pkg-config files expected by libepoxy, virglrenderer, and QEMU.
  angleMacos = pkgs.runCommand "angle-macos-${pkgs.angle.version}" { } ''
    mkdir -p $out/lib/pkgconfig
    ln -s ${pkgs.angle}/include $out/include
    for f in ${pkgs.angle}/lib/*.dylib; do
      ln -s "$f" "$out/lib/$(basename "$f")"
    done
    ln -s ${pkgs.angle}/lib/pkgconfig/angle.pc $out/lib/pkgconfig/angle.pc

    cat > $out/lib/pkgconfig/egl.pc <<EOF
    prefix=$out
    libdir=$out/lib
    includedir=$out/include
    Name: egl
    Description: ANGLE EGL (Metal)
    Version: 1.5
    Libs: -L$out/lib -lEGL
    Cflags: -I$out/include
    EOF

    cat > $out/lib/pkgconfig/glesv2.pc <<EOF
    prefix=$out
    libdir=$out/lib
    includedir=$out/include
    Name: glesv2
    Description: ANGLE OpenGL ES 2/3 (Metal)
    Version: 3.0
    Libs: -L$out/lib -lGLESv2
    Cflags: -I$out/include
    EOF

    cat > $out/lib/pkgconfig/glesv1_cm.pc <<EOF
    prefix=$out
    libdir=$out/lib
    includedir=$out/include
    Name: glesv1_cm
    Description: ANGLE OpenGL ES 1.1 (Metal)
    Version: 1.1
    Libs: -L$out/lib -lGLESv1_CM
    Cflags: -I$out/include
    EOF
  '';

  # libepoxy with Odaki's macOS EGL 1.5 / ANGLE support.
  libepoxyMacos = pkgs.libepoxy.overrideAttrs (old: {
    pname = "libepoxy-macos-egl";
    version = "1.5.10-unstable-2025";
    src = pkgs.fetchFromGitHub {
      owner = "anholt";
      repo = "libepoxy";
      rev = "1b6d7db184bb1a0d9af0e200e06a0331028eaaae";
      hash = "sha256-so6HfH12qn+wf1jkd2ny8eVUiLjHRaXvPW1WtTMwtxQ=";
    };
    patches = [ "${epoxyPatches}/patches/libepoxy-akihikodaki-egl15.patch" ];
    postPatch = ''
      patchShebangs src/*.py
    '';
    buildInputs = [ angleMacos ];
    propagatedBuildInputs = [ angleMacos ];
    mesonFlags = [
      "-Degl=yes"
      "-Dglx=no"
      "-Dx11=false"
      "-Dtests=false"
    ];
    doCheck = false;
    env = (old.env or { }) // {
      NIX_CFLAGS_COMPILE = "-I${angleMacos}/include";
      NIX_LDFLAGS = "-rpath ${angleMacos}/lib";
    };
  });

  virglUnifiedPatch = pkgs.runCommand "virglrenderer-macos-unified.patch" { } ''
    sed -e 's|^--- meson.build\.orig|--- a/meson.build|' \
        -e 's|^+++ meson.build|+++ b/meson.build|' \
        ${virglPatches}/patches/virglrenderer-macos-unified.patch > $out
  '';

  # virglrenderer 1.3.0 with macOS ANGLE/Metal/Venus patches.
  virglrendererMacos = (pkgs.virglrenderer.override {
    libepoxy = libepoxyMacos;
    vulkanSupport = true;
    nativeContextSupport = false;
    vaapiSupport = false;
  }).overrideAttrs (old: {
    pname = "virglrenderer-macos";
    patchFlags = [ "-p1" "-F3" ];
    patches = (old.patches or [ ]) ++ [ virglUnifiedPatch ] ++ (map (p: "${virglPatches}/patches/${p}") [
      "virglrenderer-venus-metal-func-ptrs.patch"
      "virglrenderer-gallium-endian.patch"
      "virglrenderer-macos-a8-swizzle.patch"
      "virglrenderer-corefoundation-link.patch"
      "virglrenderer-a8-shader-swizzle.patch"
      "virglrenderer-a8-shader-swizzle-texture.patch"
      "virglrenderer-a8-unpack-alignment.patch"
      "virglrenderer-bgra-upload-swizzle-core.patch"
      "virglrenderer-msaa-assertion-fix.patch"
      "virglrenderer-ignore-surface0-clear.patch"
      "virglrenderer-venus-errno-debug.patch"
      "virglrenderer-macos-profile-forcing.patch"
      "virglrenderer-macos-egl-profile.patch"
      "virglrenderer-texture-swizzle-core.patch"
      "virglrenderer-bgra-unified.patch"
      "virglrenderer-core-profile-frag-datalocation.patch"
      "virglrenderer-macos-core-profile-fixes.patch"
      "virglrenderer-gles-dual-source-output.patch"
      "virglrenderer-apple-cgl-workarounds.patch"
      "virglrenderer-gltexbuffer-crash-guard.patch"
      "virglrenderer-venus-mtlheap-opaque-fd.patch"
      "virglrenderer-venus-metal-protocol-sync.patch"
    ]) ++ [
      # Enable in-process Venus on macOS/Metal: initialize proxy_renderer when
      # VIRGL_RENDERER_VENUS is passed without VIRGL_RENDERER_RENDER_SERVER,
      # and use SOCK_STREAM for AF_UNIX socketpairs on Darwin.
      ./virglrenderer-macos-venus-inprocess.patch
    ];
    buildInputs = (old.buildInputs or [ ]) ++ [
      angleMacos
      pkgs.moltenvk
    ];
    mesonFlags = [
      "-Ddrm-renderers=[]"
      "-Dvenus=true"
      "-Drender-server-worker=thread"
      "-Dvideo=false"
      "-Dtests=false"
      "-Dtracing=none"
    ];
    env = (old.env or { }) // {
      NIX_CFLAGS_COMPILE = "-I${angleMacos}/include";
      NIX_LDFLAGS = "-rpath ${angleMacos}/lib -rpath ${libepoxyMacos}/lib";
    };
  });

  # QEMU 11.1.2 with native `-display cocoa,gl=es`, ANGLE, VirGL, and Venus.
  qemuVirgl = (pkgs.qemu.override {
    openGLSupport = true;
    virglSupport = true;
    rutabagaSupport = false;
    sdlSupport = false;
    spiceSupport = true;
    enableDocs = false;
    inherit hostCpuTargets;
    libepoxy = libepoxyMacos;
    virglrenderer = virglrendererMacos;
    libgbm = null;
    libdrm = null;
  }).overrideAttrs (old: {
    pname = "qemu-virgl";
    patches = (old.patches or [ ]) ++ (map (p: "${qemuPatches}/patches/${p}") [
      "qemu-venus-console-h.patch"
      "qemu-venus-console-c.patch"
      "qemu-venus-virtio-gpu-virgl.patch"
      "qemu-venus-virtio-gpu.patch"
      "qemu-venus-egl-helpers.patch"
      "qemu-venus-build.patch"
      "qemu-venus-frontends.patch"
      "qemu-venus-cocoa.patch"
      "gpu-spike-resolution-fix.patch"
    ]) ++ [
      # The Venus Cocoa patch sets dcl.ops but both initial registration
      # and console switching register the hard-coded 2D ops.  Preserve
      # the active GL ops at both sites, after the series above.
      ./qemu-virgl-cocoa-gl-listener.patch
      # Darwin HVF has no MMU notifier for host mmap(MAP_FIXED) replacements;
      # use the subregion add/del path so HVF stage-2 mappings stay coherent.
      ./qemu-virgl-darwin-no-map-fixed.patch
    ];
    buildInputs =
      (lib.filter (p: p != null) (old.buildInputs or [ ]))
      ++ [
        angleMacos
        pkgs.moltenvk
        pkgs.vulkan-loader
      ];
    configureFlags = (old.configureFlags or [ ]) ++ [
      "-Dpvg=disabled"
    ];
    # Bake rpaths at link time BEFORE QEMU's scripts/entitlement.sh signs the
    # binaries with com.apple.security.hypervisor so HVF stays valid.
    env = (old.env or { }) // {
      NIX_LDFLAGS = lib.concatStringsSep " " [
        "-rpath ${angleMacos}/lib"
        "-rpath ${libepoxyMacos}/lib"
        "-rpath ${virglrendererMacos}/lib"
        "-rpath ${pkgs.vulkan-loader}/lib"
        "-rpath ${pkgs.moltenvk}/lib"
      ];
    };
    postFixup = (old.postFixup or "") + ''
      for bin in $out/bin/qemu-system-*; do
        wrapProgram "$bin" \
          --set-default VK_ICD_FILENAMES "${pkgs.moltenvk}/share/vulkan/icd.d/MoltenVK_icd.json"
      done
    '';
  });
in
qemuVirgl
