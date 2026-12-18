# Custom r9pkgs layer assignment exercising the pkgs module argument and
# source-tree layer validation.
{ config, lib, pkgs, ... }:
{
  networking = {
    sysname = "pkg01";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  boot.initrd.packages = [
    "boot"
    "fossilsrv"
    "paqfs"
    "mount"
    "bind"
    "rc"
    "cat"
    "ventisrv"
  ];

  environment.systemPackages = with pkgs; [
    migd
    migctl
    r9-git
    stats
    bar
    paint
    vwhois
    webfs
  ];
  environment.sourceTrees = [ "r9-src" ];

  system.pkgIndex = "/cfg/r9/pkgs.idx";
  system.stateVersion = "2026.12";
}
