# Declarative rc.cfg and starship.toml settings with every module family.
{ ... }:
{
  networking = {
    sysname = "prog";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.rc = {
    enable = true;
    lineEditor = "raw";
    trueColor = true;
    syntaxHighlight = {
      enable = true;
      colors = {
        commandValid = "#7aa2f7";
        keyword = "#bb9af7";
        menuSelectedBg = "#1a1b26";
      };
    };
    completions = {
      enable = true;
      menu = false;
      dirs = [ "/lib/rc/completions" "/usr/glenda/lib/rc/completions" ];
    };
    autosuggest = { enable = true; sources = [ "completion" "history" ]; };
    history = {
      enable = true;
      path = "/usr/glenda/lib/rc_history";
      maxEntries = 20000;
      ignoreDuplicates = false;
      ignoreSpace = false;
    };
  };

  programs.starship = {
    enable = true;
    mode = "oneshot";
    preset = "gruvbox-rainbow";
    configPath = "/usr/glenda/lib/starship.toml";
    extraToml = "[custom.extra]\ncommand = \"echo hi\"\n";
    settings = {
      format = "$username$hostname$directory$git_branch$character";
      rightFormat = "$time";
      addNewline = false;
      commandTimeoutMs = 400;
      palette = "r9dark";
      palettes.r9dark = {
        teal = "#65c5bb";
        coral = "#ff796c";
        slate = "#8297ab";
      };
      modules = {
        character = {
          disabled = false;
          format = "[$symbol]($style)";
          successSymbol = "[>](bold fg:teal) ";
          errorSymbol = "[>](bold fg:coral) ";
        };
        directory = {
          disabled = false;
          format = "[$path]($style)";
          style = "bold fg:teal";
          truncationLength = 4;
          truncationSymbol = ".../";
          truncateToRepo = false;
          readOnly = true;
          readOnlyStyle = "fg:coral";
          homeSymbol = "~";
          substitutions = { "Projects" = "proj"; "Documents" = "docs"; };
        };
        gitBranch = {
          disabled = false;
          format = "($symbol$branch)";
          symbol = "git:";
          style = "bold fg:#bb9af7";
          truncationLength = 16;
          onlyAttached = true;
        };
        gitStatus = {
          disabled = false;
          format = "$all_status";
          style = "fg:coral";
          conflicted = "x";
          ahead = "^";
          behind = "v";
          diverged = "<>";
          untracked = "?";
          stashed = "$";
          modified = "!";
          staged = "+";
          renamed = ">";
          deleted = "D";
        };
        username = {
          disabled = false;
          showAlways = true;
          format = "[$user]($style)";
          styleUser = "fg:teal";
          styleRoot = "fg:coral";
        };
        hostname = {
          disabled = false;
          sshOnly = false;
          format = "[$hostname]($style)";
          style = "fg:slate";
          trimAt = 8;
        };
        cmdDuration = {
          disabled = false;
          minTime = 1500;
          format = "took $duration";
          style = "fg:slate";
          showMilliseconds = true;
        };
        status = {
          disabled = false;
          format = "[$status]($style)";
          symbol = "x";
          style = "fg:coral";
          mapSymbol = true;
        };
        time = {
          disabled = false;
          format = "[$time]($style)";
          style = "fg:slate";
          timeFormat = "%H:%M";
          use12hr = true;
        };
        jobs = {
          disabled = false;
          format = "[$symbol]($style)";
          symbol = "&";
          style = "fg:teal";
          threshold = 3;
        };
        rust = {
          disabled = false;
          format = "[$symbol$version]($style)";
          symbol = "R";
          style = "fg:coral";
          detectExtensions = [ "rs" "rlib" ];
          detectFiles = [ "Cargo.toml" "rust-toolchain.toml" ];
        };
        nixShell = {
          disabled = false;
          format = "[$symbol$state]($style)";
          symbol = "N";
          style = "fg:slate";
          impureMsg = "impure";
          pureMsg = "pure";
        };
        memoryUsage = {
          disabled = true;
          threshold = 80;
          format = "[$symbol$percentage]($style)";
          symbol = "M";
          style = "fg:coral";
        };
        r9Mesh = {
          disabled = false;
          format = "[$symbol$domain]($style)";
          symbol = "C";
          style = "fg:teal";
        };
        r9Generation = {
          disabled = false;
          format = "[$symbol$generation]($style)";
          symbol = "G";
          style = "fg:slate";
        };
      };
      envVar.R9_TEST = {
        variable = "R9_TEST";
        symbol = "!";
        style = "bold green";
        format = "[$symbol$value]($style)";
        disabled = false;
      };
      custom.hello = {
        command = "echo hi";
        when = "true";
        symbol = "H";
        style = "bold blue";
        format = "[$symbol]($style)";
        disabled = false;
      };
    };
  };

  system.stateVersion = "2026.12";
}
