# All 30 colour roles overridden: RGB and RGBA, mixed case, alpha last.
{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    background = { fit = "stretch"; color = "#AbCdEf80"; };
    effects.dropShadow.color = "#0a0B0c";
    theme.colors = {
      desktop = "#13579B";
      windowBg = "#59E269fF";
      windowBgUnfocused = "#a06D37";
      windowFg = "#E6F80500";
      cursor = "#2D82d3";
      focusBorder = "#740dA1fF";
      idleBorder = "#bA986F";
      scrollBg = "#01233d00";
      scrollThumb = "#47aE0B";
      scrollRule = "#8e38D9fF";
      menuBg = "#d4c3a7";
      menuItemBg = "#2F4A55CC";
      menuBorder = "#1b4e7500";
      menuHover = "#61d943";
      menuText = "#A86411fF";
      menuHoverText = "#eEeEdF";
      sweep = "#3579Ad00";
      selectionBg = "#7C047B";
      selectionFg = "#C28f49fF";
      pointerFill = "#091A17";
      pointerOutline = "#4fA4E500";
      titleBg = "#962Fb3";
      titleFocused = "#DcBa81fF";
      titleIdle = "#23454F";
      gpuPlaceholder = "#69D01d00";
      vdbarBg = "#b05AeB";
      vdbarActive = "#F6E5B9fF";
      vdbarTab = "#3D7087";
      vdbarText = "#83Fb5500";
      vdbarBadge = "#cA8623";
    };
  };

  system.stateVersion = "2026.12";
}
