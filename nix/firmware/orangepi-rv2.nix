# Pinned Orange Pi RV2 (SpacemiT K1) boot-chain inputs.
#
# Vendor-compatible first-boot chain: SpacemiT FSBL (vendor U-Boot SPL
# wrapper + bootinfo_sd header), SpacemiT OpenSBI fw_dynamic.itb, vendor
# U-Boot proper u-boot.itb with the same OpenSBI blob embedded.  Sources
# are pinned to exact commits and content hashes; the K1 DDR init is the
# vendor SoC code already in the FSBL tree (no proprietary DDK blobs).
# The board DTB is built from pinned mainline Linux DTS sources plus the r9
# RAM/OpenSBI reserved-memory patch; all SD-image and firmware cross-build
# inputs are derived here so the SD layout and firmware versions have one
# source of truth.
{ pkgs, lib, dtc ? pkgs.dtc, root ? ../.. }:
let
  cross = pkgs.pkgsCross.riscv64;
  crossPrefix = cross.stdenv.cc.targetPrefix;
  expectedDtbSha256 = "bda37d58b1b6da8174b710435f76061558582f99a8ae414c720728660db75a1e";

  fsbl = pkgs.fetchurl {
    name = "spacemit-uboot-2022.10-3b5dc97b.tar.gz";
    url = "https://github.com/spacemit-com/uboot-2022.10/archive/3b5dc97b7e4909fe434405d222353553b2124b6a.tar.gz";
    hash = "sha256-c3IalxO9vHsGqRYVIKzP3a5sKZqoPxrUYiHONSpqZZI=";
  };

  opensbiSrc = pkgs.fetchurl {
    name = "spacemit-opensbi-fe3b1fbb.tar.gz";
    url = "https://github.com/spacemit-com/opensbi/archive/fe3b1fbb9a216d23a70988ee516ee60771417a7e.tar.gz";
    hash = "sha256-yE2oEIO5gmH4Bk/1dvcDk0F2ctgT9S3Jmdm/JcTRY7c=";
  };

  # Mainline Linux DTS inputs, pinned to one exact commit.  Each raw file
  # is fetched by content hash; the r9 patch adds the RV2 RAM banks and
  # OpenSBI reserved-memory window (mainline has neither).
  linuxDtsRev = "19ccdec18fd37b0d8444f1eccf231f2e344450a2";
  linuxRaw = path: hash: pkgs.fetchurl {
    url = "https://raw.githubusercontent.com/torvalds/linux/${linuxDtsRev}/${path}";
    inherit hash;
  };
  dtsFiles = {
    "arch/riscv/boot/dts/spacemit/k1-orangepi-rv2.dts" =
      linuxRaw "arch/riscv/boot/dts/spacemit/k1-orangepi-rv2.dts" "sha256-Aqn8TGO4cbI7z5otZo0042QbNUffjTJMKr2+RvN+Fs8=";
    "arch/riscv/boot/dts/spacemit/k1.dtsi" =
      linuxRaw "arch/riscv/boot/dts/spacemit/k1.dtsi" "sha256-hZgCzLGs33i3Xdd+6gYh+mbkNNFUmNLC8AN6e7YwhTQ=";
    "arch/riscv/boot/dts/spacemit/k1-opp.dtsi" =
      linuxRaw "arch/riscv/boot/dts/spacemit/k1-opp.dtsi" "sha256-Z9vri/DCEFQe7clN83XhbUJhgCTd6RpAvn5sDWuiVN8=";
    "arch/riscv/boot/dts/spacemit/k1-pinctrl.dtsi" =
      linuxRaw "arch/riscv/boot/dts/spacemit/k1-pinctrl.dtsi" "sha256-DxOOgV0rGIL6tL2RREldGlJ5vNm7PQ3yFHtON6oGlK4=";
    "arch/riscv/boot/dts/spacemit/k1-pdma.h" =
      linuxRaw "arch/riscv/boot/dts/spacemit/k1-pdma.h" "sha256-UH1KFvKntklOcdOby7qQnLp6DGSxm3fpaNO1KCt64lA=";
    "include/dt-bindings/clock/spacemit,k1-syscon.h" =
      linuxRaw "include/dt-bindings/clock/spacemit,k1-syscon.h" "sha256-OHZItaPF50+JEu0KCaj632+j6BVY5kOhV3Zh206DjtY=";
    "include/dt-bindings/gpio/gpio.h" =
      linuxRaw "include/dt-bindings/gpio/gpio.h" "sha256-VCOzhmh36tCSDsl4tbBy8GCHRDAzpyRFs5+u2PKI3cE=";
    "include/dt-bindings/phy/phy.h" =
      linuxRaw "include/dt-bindings/phy/phy.h" "sha256-G9ZihjYvAkh9O17u+0vjIhuUmx7sv8TKcX+7vl6KYb4=";
  };

  rv2Dtb = pkgs.stdenvNoCC.mkDerivation {
    pname = "k1-orangepi-rv2-dtb";
    version = linuxDtsRev;
    dontUnpack = true;
    nativeBuildInputs = [ pkgs.bash pkgs.coreutils pkgs.diffutils pkgs.gcc dtc ];
    buildPhase = ''
      runHook preBuild
      mkdir -p tree include
      ${lib.concatStringsSep "\n" (lib.mapAttrsToList (path: src: ''
        mkdir -p "tree/$(dirname ${lib.escapeShellArg path})"
        cp ${src} "tree/${path}"
      '') dtsFiles)}
      cd tree
      patch -p1 < ${root + "/nix/firmware/k1-orangepi-rv2-r9.patch"}
      cpp -nostdinc -I include -I arch/riscv/boot/dts/spacemit -undef -D__DTS__ \
        -x assembler-with-cpp -o "$TMPDIR/k1-orangepi-rv2.dts" \
        arch/riscv/boot/dts/spacemit/k1-orangepi-rv2.dts
      dtc -I dts -O dtb -o "$TMPDIR/k1-orangepi-rv2.dtb" "$TMPDIR/k1-orangepi-rv2.dts"
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p "$out"
      install -m644 "$TMPDIR/k1-orangepi-rv2.dtb" "$out/k1-orangepi-rv2.dtb"
      got=$(sha256sum "$out/k1-orangepi-rv2.dtb" | cut -d' ' -f1)
      if [ "$got" != "${expectedDtbSha256}" ]; then
        echo "k1-orangepi-rv2.dtb: sha256 $got != pinned ${expectedDtbSha256}" >&2
        exit 1
      fi
      runHook postInstall
    '';
  };

  opensbi = pkgs.stdenvNoCC.mkDerivation {
    pname = "spacemit-opensbi";
    version = "fe3b1fbb";
    src = opensbiSrc;
    nativeBuildInputs = [
      cross.stdenv.cc
      pkgs.gnumake
      pkgs.bash
      pkgs.coreutils
      pkgs.python3
      pkgs.dtc
      pkgs.ubootTools
    ];
    buildPhase = ''
      runHook preBuild
      patchShebangs scripts
      export GENFLAGS="-std=gnu11 -Wno-error=maybe-uninitialized"
      make -j$NIX_BUILD_CORES PLATFORM=generic PLATFORM_DEFCONFIG=k1_defconfig \
        CROSS_COMPILE=${crossPrefix} \
        O=build
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p "$out/firmware"
      install -m644 build/platform/generic/firmware/fw_dynamic.bin "$out/firmware/fw_dynamic.bin"
      install -m644 build/platform/generic/firmware/fw_dynamic.itb "$out/firmware/fw_dynamic.itb"
      install -Dm644 ${root + "/firmware/rv2/LICENCE.opensbi-BSD-2-Clause"} \
        "$out/share/licenses/spacemit-opensbi/COPYING.BSD"
      runHook postInstall
    '';
    meta = {
      description = "SpacemiT K1/Orange Pi RV2 OpenSBI fw_dynamic";
      license = lib.licenses.bsd2;
      platforms = lib.platforms.linux;
    };
  };

  uboot = pkgs.stdenvNoCC.mkDerivation {
    pname = "spacemit-uboot-2022.10";
    version = "3b5dc97b";
    src = fsbl;
    nativeBuildInputs = [
      cross.stdenv.cc
      pkgs.stdenv.cc
      pkgs.gnumake
      pkgs.bash
      pkgs.coreutils
      pkgs.python3
      pkgs.bison
      pkgs.flex
      pkgs.pkg-config
      pkgs.openssl
      pkgs.bc
      pkgs.dtc
      pkgs.gnutar
      pkgs.gzip
      pkgs.which
    ];
    buildPhase = ''
      runHook preBuild
      patchShebangs scripts tools
      export OPENSBI=${opensbi}/firmware/fw_dynamic.bin
      make -j$NIX_BUILD_CORES ARCH=riscv \
        CROSS_COMPILE=${crossPrefix} \
        k1_defconfig
      make -j$NIX_BUILD_CORES ARCH=riscv \
        CROSS_COMPILE=${crossPrefix} \
        HOSTCC=cc \
        all
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir -p "$out/firmware"
      for f in FSBL.bin bootinfo_sd.bin u-boot.itb u-boot-env-default.bin; do
        [ -s "$f" ] || { echo "spacemit uboot: missing $f" >&2; exit 1; }
        install -m644 "$f" "$out/firmware/$f"
      done
      install -Dm644 ${root + "/firmware/rv2/LICENCE.uboot-GPL-2.0"} \
        "$out/share/licenses/spacemit-uboot/gpl-2.0.txt"
      install -Dm644 ${root + "/firmware/rv2/NOTICE.uboot-Licenses-README"} \
        "$out/share/licenses/spacemit-uboot/README"
      runHook postInstall
    '';
    meta = {
      description = "SpacemiT K1 vendor U-Boot SPL FSBL, bootinfo and U-Boot FIT";
      license = lib.licenses.gpl2Plus;
      platforms = lib.platforms.linux;
    };
  };

  all = pkgs.runCommand "orangepi-rv2-firmware" { } ''
    mkdir -p "$out/firmware" "$out/share/licenses"
    install -m644 ${rv2Dtb}/k1-orangepi-rv2.dtb "$out/firmware/k1-orangepi-rv2.dtb"
    install -m644 ${opensbi}/firmware/fw_dynamic.bin "$out/firmware/fw_dynamic.bin"
    install -m644 ${opensbi}/firmware/fw_dynamic.itb "$out/firmware/fw_dynamic.itb"
    for f in ${uboot}/firmware/*; do
      install -m644 "$f" "$out/firmware/$(basename "$f")"
    done
    cp -r ${uboot}/share/licenses/. "$out/share/licenses/"
    cp -r ${opensbi}/share/licenses/. "$out/share/licenses/"
    chmod -R u+w "$out/share/licenses"
    install -m644 ${root + "/nix/hardware/boards/orangepi-rv2-extents.manifest"} "$out/firmware/extents.manifest"
  '';

  mkSdImage = { firmware ? all, kernelFlat, initrd, diskMiB ? 512 }:
    pkgs.stdenvNoCC.mkDerivation {
      pname = "orangepi-rv2-sd-image";
      version = "0";
      dontUnpack = true;
      nativeBuildInputs = [ pkgs.python3 pkgs.coreutils ];
      buildPhase = ''
        runHook preBuild
        mkdir -p "$TMPDIR/image"
        ${pkgs.python3}/bin/python3 ${root + "/scripts/rv2_sd_image.py"} \
          --manifest ${root + "/nix/hardware/boards/orangepi-rv2-extents.manifest"} \
          --firmware-dir ${firmware}/firmware \
          --kernel-flat ${kernelFlat} \
          --initrd ${initrd} \
          --out "$TMPDIR/image/rv2-installer.img" \
          --report "$TMPDIR/image/sd-image-report.json" \
          --disk-mib ${toString diskMiB}
        runHook postBuild
      '';
      installPhase = ''
        runHook preInstall
        mkdir -p "$out"
        mv "$TMPDIR/image/rv2-installer.img" "$out/"
        mv "$TMPDIR/image/sd-image-report.json" "$out/"
        runHook postInstall
      '';
    };
in
{
  inherit rv2Dtb opensbi uboot all mkSdImage;
}
