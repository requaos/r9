# Pinned Arm Mali CSF firmware for Panthor-driven Valhall Gen10 GPUs
# (Mali-G610 MP4 on RK3588S, arch10.8).  Proprietary Arm firmware; the
# verbatim EULA is committed at firmware/mali/LICENCE.mali_csffw and
# recorded in THIRD_PARTY_LICENSES.md.  Only the firmware binary and EULA
# are packaged here.
{ pkgs }:
let
  firmware = pkgs.fetchurl {
    pname = "mali_csffw";
    version = "arch10.8";
    url = "https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/arm/mali/arch10.8/mali_csffw.bin";
    # 282624 bytes; fetchurl fails the build if the content hash differs.
    hash = "sha256-onhH6hH477MTY0DDuoqrQTriUUXutKf2T/Xt2CmiQFs=";
  };
in
pkgs.stdenvNoCC.mkDerivation {
  pname = "mali-csffw";
  version = "arch10.8";
  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;
  installPhase = ''
    runHook preInstall
    install -Dm644 ${firmware} "$out/lib/firmware/arm/mali/arch10.8/mali_csffw.bin"
    install -Dm644 ${../../firmware/mali/LICENCE.mali_csffw} "$out/share/licenses/mali_csffw/LICENCE.mali_csffw"
    runHook postInstall
  '';
  meta = {
    description = "Arm Mali CSF firmware (arch10.8) required by Panthor";
    license = pkgs.lib.licenses.unfreeRedistributableFirmware;
    platforms = pkgs.lib.platforms.all;
  };
}
