//! Desktop customization: option tree, typed projection, canonical JSON,
//! coded invariants, structural rejections and emitter round trips.

#![forbid(unsafe_code)]

use r9_nixcfg::r9_desktop_config::{
    ColorRole, Fit, FontSource, FontWeight, GeometryValue, OrnamentTheme, PillarFade, PillarLedges,
    Preset, RawDesktopSettings, RawScrollStep, ScrollStep, StartupWindow,
};
use r9_nixcfg::{
    EvaluatedGeneration, MemoryLoader, NixCfgError, NixValue, NodeSpec, emit_configuration_nix,
    evaluate_node_config, patch_nix_attr_lossless,
};

const ENTRY: &str = "/cfg/r9/configuration.nix";

const SORTED_ROLES: [&str; 30] = [
    "cursor",
    "desktop",
    "focusBorder",
    "gpuPlaceholder",
    "idleBorder",
    "menuBg",
    "menuBorder",
    "menuHover",
    "menuHoverText",
    "menuItemBg",
    "menuText",
    "pointerFill",
    "pointerOutline",
    "scrollBg",
    "scrollRule",
    "scrollThumb",
    "selectionBg",
    "selectionFg",
    "sweep",
    "titleBg",
    "titleFocused",
    "titleIdle",
    "vdbarActive",
    "vdbarBadge",
    "vdbarBg",
    "vdbarTab",
    "vdbarText",
    "windowBg",
    "windowBgUnfocused",
    "windowFg",
];

const DESIGN_EXAMPLE: &str = r##"
  services.desktop = {
    enable = true;
    background = { image = "/lib/wall/shore.png"; fit = "fill"; color = "#18252D"; };
    theme = {
      preset = "dark";
      borderWidth = 3;
      colors = { focusBorder = "#65D9BF"; cursor = "#FFCA68"; windowBgUnfocused = "#232830F0"; };
    };
    effects = {
      dropShadow = { enable = true; offsetX = -3; offsetY = 6; radius = 10; spread = 1;
                     color = "#051020CC"; opacity = 40; };
      windowOpacity = { focused = 100; unfocused = 85; };
    };
    shell.font = { source = "builtin"; family = "mono"; scale = 2; lineSpacing = 3; padding = 8; };
    input = {
      mouse.bindings = [ "ctrl+right=button2" "alt+left=button3" "shift+right=cut"
                         "meta+left=paste" "left+right=middle" "ctrl+alt+middle=button1" ];
      scroll = { linesPerStep = 5; invert = true; followsPointer = false; };
    };
  };
"##;

fn node(body: &str) -> String {
    format!(
        r#"
{{ config, lib, ... }}:
{{
  networking = {{ sysname = "desk"; domain = "glenda.r9"; }};
  mesh.authority = {{ enable = true; mode = "standalone"; }};
  system.stateVersion = "2026.12";
{body}
}}
"#
    )
}

fn eval_files(files: &[(&str, &str)]) -> Result<EvaluatedGeneration, NixCfgError> {
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
    for (path, text) in files {
        loader.insert(*path, *text);
    }
    evaluate_node_config(&loader, ENTRY, "x86_64")
}

fn eval(body: &str) -> Result<EvaluatedGeneration, NixCfgError> {
    eval_files(&[(ENTRY, &node(body))])
}

fn spec(body: &str) -> NodeSpec {
    eval(body).unwrap_or_else(|err| panic!("evaluation failed: {err}")).spec
}

fn raw(body: &str) -> RawDesktopSettings {
    spec(body).services.desktop.settings.to_raw()
}

fn code(body: &str) -> &'static str {
    match eval(body) {
        Ok(_) => panic!("expected a coded failure for {body}"),
        Err(err) => err.schema_code().unwrap_or_else(|| panic!("uncoded failure: {err}")),
    }
}

fn structural(body: &str) -> NixCfgError {
    match eval(body) {
        Ok(_) => panic!("expected a structural failure for {body}"),
        Err(err) => {
            assert_eq!(err.schema_code(), None, "must not be coded: {err}");
            err
        }
    }
}

fn desktop_json(spec: &NodeSpec) -> String {
    let json = spec.to_canonical_json();
    let start = json.find("\"desktop\":").expect("desktop key") + "\"desktop\":".len();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (offset, ch) in json[start..].char_indices() {
        if in_str {
            match (escaped, ch) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return json[start..start + offset + 1].to_owned();
                }
            }
            _ => {}
        }
    }
    panic!("unterminated desktop object");
}

fn colors_json(overrides: &[(&str, &str)]) -> String {
    let items: Vec<String> = SORTED_ROLES
        .iter()
        .map(|role| match overrides.iter().find(|(key, _)| key == role) {
            Some((_, value)) => format!("\"{role}\":\"{value}\""),
            None => format!("\"{role}\":null"),
        })
        .collect();
    format!("{{{}}}", items.join(","))
}

#[test]
fn defaults_project_to_contract_defaults() {
    let node = spec("");
    assert_eq!(node.services.desktop.settings.to_raw(), RawDesktopSettings::default());
    assert!(!node.services.desktop.enable);
}

#[test]
fn default_desktop_canonical_json_golden() {
    let expected = format!(
        concat!(
            r##"{{"autoLaunch":["acme"],"background":{{"color":null,"fit":"cover","image":null}},"##,
            r##""bar":{{"dateFormat":"%Y-%m-%d %H:%M","enable":false,"position":"br","separator":" | ","showSwap":true,"showSysstat":true,"width":0}},"##,
            r##""effects":{{"dropShadow":{{"color":"#000000","enable":false,"offsetX":4,"offsetY":6,"opacity":35,"radius":8,"spread":0}},"windowOpacity":{{"focused":100,"unfocused":100}}}},"##,
            r##""enable":false,"exportRemoteRio":false,"##,
            r##""fbcons":{{"enable":false,"font":null}},"##,
            r##""input":{{"mouse":{{"bindings":[],"chordSlopPx":4,"chordWindowMs":55}},"scroll":{{"followsPointer":true,"invert":false,"linesPerStep":1,"wheel":{{"enable":true}}}}}},"##,
            r##""localWorkspaces":4,"##,
            r##""ornaments":{{"defaultTheme":"by-label","dwellDelayMs":10000,"enable":false,"growthTickMs":125,"pillarFade":"bayer-dither","pillarLedges":"windows","vineSway":false}},"##,
            r##""plumber":{{"enable":false,"enableR9Enroll":true,"extraRules":[],"rulesFiles":["/sys/lib/plumb/basic"]}},"##,
            r##""shell":{{"font":{{"antialias":false,"fallbackPaths":[],"family":"mono","lineSpacing":2,"padding":6,"path":null,"scale":2,"size":0,"source":"builtin","weight":"normal"}},"trueColor":true}},"##,
            r##""theme":{{"borderWidth":4,"colors":{},"menu":{{"cornerRadius":0,"itemBevel":{{"enable":false,"thickness":1}},"itemCornerRadius":0,"itemGap":0,"itemInset":0}},"preset":"plan9-classic","scrollbar":{{"thumbCornerRadius":0,"trackCornerRadius":0}},"window":{{"bevel":{{"enable":false}},"cornerRadius":0}}}},"vdbarEnable":true,"windowManager":"rio-gpui"}}"##
        ),
        colors_json(&[])
    );
    assert_eq!(desktop_json(&spec("")), expected);
}

#[test]
fn design_example_canonical_json_golden() {
    let expected = format!(
        concat!(
            r##"{{"autoLaunch":["acme"],"background":{{"color":"#18252D","fit":"fill","image":"/lib/wall/shore.png"}},"##,
            r##""bar":{{"dateFormat":"%Y-%m-%d %H:%M","enable":false,"position":"br","separator":" | ","showSwap":true,"showSysstat":true,"width":0}},"##,
            r##""effects":{{"dropShadow":{{"color":"#051020CC","enable":true,"offsetX":-3,"offsetY":6,"opacity":40,"radius":10,"spread":1}},"windowOpacity":{{"focused":100,"unfocused":85}}}},"##,
            r##""enable":true,"exportRemoteRio":false,"##,
            r##""fbcons":{{"enable":false,"font":null}},"##,
            r##""input":{{"mouse":{{"bindings":["ctrl+right=button2","alt+left=button3","shift+right=cut","meta+left=paste","left+right=middle","ctrl+alt+middle=button1"],"chordSlopPx":4,"chordWindowMs":55}},"scroll":{{"followsPointer":false,"invert":true,"linesPerStep":5,"wheel":{{"enable":true}}}}}},"##,
            r##""localWorkspaces":4,"##,
            r##""ornaments":{{"defaultTheme":"by-label","dwellDelayMs":10000,"enable":false,"growthTickMs":125,"pillarFade":"bayer-dither","pillarLedges":"windows","vineSway":false}},"##,
            r##""plumber":{{"enable":true,"enableR9Enroll":true,"extraRules":[],"rulesFiles":["/sys/lib/plumb/basic"]}},"##,
            r##""shell":{{"font":{{"antialias":false,"fallbackPaths":[],"family":"mono","lineSpacing":3,"padding":8,"path":null,"scale":2,"size":0,"source":"builtin","weight":"normal"}},"trueColor":true}},"##,
            r##""theme":{{"borderWidth":3,"colors":{},"menu":{{"cornerRadius":0,"itemBevel":{{"enable":false,"thickness":1}},"itemCornerRadius":0,"itemGap":0,"itemInset":0}},"preset":"dark","scrollbar":{{"thumbCornerRadius":0,"trackCornerRadius":0}},"window":{{"bevel":{{"enable":false}},"cornerRadius":0}}}},"vdbarEnable":true,"windowManager":"rio-gpui"}}"##
        ),
        colors_json(&[
            ("cursor", "#FFCA68"),
            ("focusBorder", "#65D9BF"),
            ("windowBgUnfocused", "#232830F0")
        ])
    );
    assert_eq!(desktop_json(&spec(DESIGN_EXAMPLE)), expected);
}

#[test]
fn every_leaf_is_projected() {
    let r = raw(r##"
  services.desktop = {
    background = { image = "/lib/wall/a.png"; fit = "tile"; color = "#11223344"; };
    theme = { preset = "light"; borderWidth = 2; colors.sweep = "#abcdef";
              window = { cornerRadius = 20; bevel.enable = true; };
              menu = { cornerRadius = 18; itemCornerRadius = 16; itemGap = 8; itemInset = 7;
                       itemBevel = { enable = true; thickness = 3; }; };
              scrollbar = { trackCornerRadius = 9; thumbCornerRadius = 11; }; };
    effects.dropShadow = { enable = true; offsetX = -128; offsetY = 128; radius = 64; spread = 32;
                           color = "#ffffff"; opacity = 0; };
    effects.windowOpacity = { focused = 0; unfocused = 1; };
    shell.font = { source = "plan9"; family = "mono"; path = "/lib/font/mono/regular.font";
                   scale = 6; size = 96; lineSpacing = 0; padding = 32; weight = "bold"; antialias = true; };
    input.mouse = { bindings = [ "left=button1" ]; chordWindowMs = 250; chordSlopPx = 0; };
    input.scroll = { linesPerStep = "page"; invert = true; followsPointer = false; wheel.enable = false; };
    ornaments = {
      enable = true; dwellDelayMs = 3600000; growthTickMs = 2000;
      defaultTheme = "filigree"; pillarLedges = "screen-bottom"; pillarFade = "smooth-alpha";
      vineSway = true;
    };
  };
"##);
    assert_eq!(r.background_image.as_deref(), Some("/lib/wall/a.png"));
    assert_eq!(r.background_fit, "tile");
    assert_eq!(r.background_color.as_deref(), Some("#11223344"));
    assert_eq!(r.theme_preset, "light");
    assert_eq!(r.theme_border_width, 2);
    assert_eq!(r.theme_window_corner_radius, 20);
    assert!(r.theme_window_bevel_enable);
    assert_eq!(r.theme_menu_corner_radius, 18);
    assert_eq!(r.theme_menu_item_corner_radius, 16);
    assert_eq!(r.theme_menu_item_gap, 8);
    assert_eq!(r.theme_menu_item_inset, 7);
    assert!(r.theme_menu_item_bevel_enable);
    assert_eq!(r.theme_menu_item_bevel_thickness, 3);
    assert_eq!(r.theme_scrollbar_track_corner_radius, 9);
    assert_eq!(r.theme_scrollbar_thumb_corner_radius, 11);
    assert_eq!(r.theme_colors.get(&ColorRole::Sweep).map(String::as_str), Some("#abcdef"));
    assert_eq!(r.theme_colors.len(), 1);
    assert!(r.shadow_enable);
    assert_eq!((r.shadow_offset_x, r.shadow_offset_y), (-128, 128));
    assert_eq!((r.shadow_radius, r.shadow_spread, r.shadow_opacity), (64, 32, 0));
    assert_eq!(r.shadow_color, "#ffffff");
    assert_eq!((r.opacity_focused, r.opacity_unfocused), (0, 1));
    assert_eq!(r.font_source, "plan9");
    assert_eq!(r.font_path.as_deref(), Some("/lib/font/mono/regular.font"));
    assert_eq!((r.font_scale, r.font_size, r.font_line_spacing, r.font_padding), (6, 96, 0, 32));
    assert_eq!(r.font_weight, "bold");
    assert!(r.font_antialias);
    assert_eq!(r.mouse_bindings, vec!["left=button1".to_owned()]);
    assert_eq!((r.chord_window_ms, r.chord_slop_px), (250, 0));
    assert_eq!(r.scroll_lines_per_step, RawScrollStep::Str("page".to_owned()));
    assert!(r.scroll_invert);
    assert!(!r.scroll_follows_pointer);
    assert!(!r.scroll_wheel_enable);
    assert!(r.ornaments_enable);
    assert_eq!((r.ornaments_dwell_delay_ms, r.ornaments_growth_tick_ms), (3_600_000, 2000));
    assert_eq!(r.ornaments_default_theme, "filigree");
    assert_eq!(r.ornaments_pillar_ledges, "screen-bottom");
    assert_eq!(r.ornaments_pillar_fade, "smooth-alpha");
    assert!(r.ornaments_vine_sway);

    let settings = spec(r#"services.desktop.shell.font = { source = "plan9"; path = "/f.font"; weight = "bold"; };"#)
        .services
        .desktop
        .settings;
    assert_eq!(settings.shell.font.source, FontSource::Plan9);
    assert_eq!(settings.shell.font.weight, FontWeight::Bold);
}

#[test]
fn presets_colour_overrides_and_aliases_keep_raw_spellings() {
    for preset in ["plan9-classic", "dark", "light"] {
        let settings = spec(&format!(r#"services.desktop.theme.preset = "{preset}";"#))
            .services
            .desktop
            .settings;
        assert_eq!(settings.theme.preset.as_str(), preset);
    }
    for (alias, parsed) in [("fill", Fit::Fill), ("fit", Fit::Fit), ("cover", Fit::Cover)] {
        let node = spec(&format!(r#"services.desktop.background.fit = "{alias}";"#));
        assert_eq!(node.services.desktop.settings.background.fit, parsed);
        assert!(desktop_json(&node).contains(&format!(r#""fit":"{alias}""#)));
    }
    let mut body = String::from("services.desktop.theme.colors = {\n");
    for role in ColorRole::ALL {
        body.push_str(&format!("    {} = \"#aAbBcC{:02x}\";\n", role.key(), *role as u8));
    }
    body.push_str("  };");
    let node = spec(&body);
    assert_eq!(node.services.desktop.settings.theme.colors.len(), 30);
    assert!(desktop_json(&node).contains(r##""cursor":"#aAbBcC04""##));
    assert_eq!(node.services.desktop.settings.theme.preset, Preset::Plan9Classic);
}

#[test]
fn int_or_str_scroll_step() {
    let step = |value: &str| {
        spec(&format!("services.desktop.input.scroll.linesPerStep = {value};"))
            .services
            .desktop
            .settings
            .scroll
            .lines_per_step
    };
    assert_eq!(step("7"), ScrollStep::Lines(7));
    assert_eq!(step("\"page\""), ScrollStep::Page);
    assert_eq!(step("9223372036854775807"), ScrollStep::Lines(i64::MAX as u64));
    let node = spec(r#"services.desktop.input.scroll.linesPerStep = "page";"#);
    assert!(desktop_json(&node).contains(r#""linesPerStep":"page""#));
    let node = spec("services.desktop.input.scroll.linesPerStep = 9223372036854775807;");
    assert!(desktop_json(&node).contains(r#""linesPerStep":9223372036854775807"#));
    assert_eq!(
        code(r#"services.desktop.input.scroll.linesPerStep = "pages";"#),
        "E_DESKTOP_SCROLL"
    );
    assert_eq!(code("services.desktop.input.scroll.linesPerStep = -1;"), "E_DESKTOP_SCROLL");
    let err = structural("services.desktop.input.scroll.linesPerStep = true;");
    assert!(
        matches!(err, NixCfgError::TypeMismatch { ref attr_path, .. }
        if attr_path == "services.desktop.input.scroll.linesPerStep"),
        "{err}"
    );
    structural("services.desktop.input.scroll.linesPerStep = [ 1 ];");
}

#[test]
fn module_priorities_and_binding_list_merge() {
    let profile = r#"
{ config, lib, ... }:
{
  services.desktop = {
    theme = { preset = lib.mkDefault "light"; borderWidth = 3; };
    input.mouse.bindings = [ "ctrl+right=button2" "alt+left=plumb" ];
    input.scroll.linesPerStep = lib.mkDefault 3;
    effects = lib.mkIf config.services.desktop.enable { dropShadow.enable = true; };
  };
}
"#;
    let entry = node(
        r#"
  imports = [ ./profile.nix ];
  services.desktop = {
    enable = true;
    theme = { preset = "dark"; borderWidth = lib.mkForce 2; };
    input.mouse.bindings = [ "shift+right=cut" "meta+left=paste" ];
    effects.windowOpacity.unfocused = lib.mkIf config.services.desktop.effects.dropShadow.enable 90;
    shell.font.weight = lib.mkIf (config.services.desktop.theme.preset == "light") "bold";
  };
"#,
    );
    let generation = eval_files(&[("/cfg/r9/profile.nix", profile), (ENTRY, &entry)]).unwrap();
    let r = generation.spec.services.desktop.settings.to_raw();
    assert_eq!(r.theme_preset, "dark");
    assert_eq!(r.theme_border_width, 2);
    assert_eq!(
        r.mouse_bindings,
        ["ctrl+right=button2", "alt+left=plumb", "shift+right=cut", "meta+left=paste"]
    );
    assert_eq!(r.scroll_lines_per_step, RawScrollStep::Int(3));
    assert!(r.shadow_enable);
    assert_eq!(r.opacity_unfocused, 90);
    assert_eq!(r.font_weight, "normal");
}

#[test]
fn one_failure_per_code() {
    let cases: &[(&str, &str)] = &[
        (r#"services.desktop.background.image = "wall.png";"#, "E_DESKTOP_PATH"),
        (r#"services.desktop.background.fit = "zoom";"#, "E_DESKTOP_FIT"),
        (r##"services.desktop.theme.colors.cursor = "#12345";"##, "E_DESKTOP_COLOR"),
        (r#"services.desktop.theme.preset = "neon";"#, "E_DESKTOP_PRESET"),
        ("services.desktop.theme.borderWidth = 17;", "E_DESKTOP_BORDER"),
        ("services.desktop.effects.dropShadow.offsetX = -129;", "E_DESKTOP_SHADOW"),
        ("services.desktop.effects.windowOpacity.unfocused = 101;", "E_DESKTOP_OPACITY"),
        (r#"services.desktop.shell.font.source = "ttf";"#, "E_DESKTOP_FONT_SOURCE"),
        ("services.desktop.shell.font.size = 5;", "E_DESKTOP_FONT_METRICS"),
        (r#"services.desktop.shell.font.weight = "thin";"#, "E_DESKTOP_FONT_WEIGHT"),
        (r#"services.desktop.input.mouse.bindings = [ "wheel=button1" ];"#, "E_DESKTOP_BINDING"),
        (
            r#"services.desktop.input.mouse.bindings = [ "left=cut" "left=snarf" ];"#,
            "E_DESKTOP_BINDING_CONFLICT",
        ),
        ("services.desktop.input.mouse.chordSlopPx = 33;", "E_DESKTOP_CHORD_TIMING"),
        ("services.desktop.input.scroll.linesPerStep = 0;", "E_DESKTOP_SCROLL"),
        ("services.desktop.ornaments.dwellDelayMs = -1;", "E_DESKTOP_ORNAMENT_TIMING"),
        ("services.desktop.ornaments.growthTickMs = 0;", "E_DESKTOP_ORNAMENT_TIMING"),
        (r#"services.desktop.ornaments.defaultTheme = "neon";"#, "E_DESKTOP_ORNAMENT_THEME"),
        (r#"services.desktop.ornaments.pillarLedges = "floor";"#, "E_DESKTOP_ORNAMENT_PILLAR"),
        (r#"services.desktop.ornaments.pillarFade = "alpha";"#, "E_DESKTOP_ORNAMENT_PILLAR"),
    ];
    for (body, expected) in cases {
        assert_eq!(code(body), *expected, "{body}");
    }
}

#[test]
fn coded_failure_names_the_offending_path_and_index() {
    let err = eval(r#"services.desktop.input.mouse.bindings = [ "left=button1" "Left=button2" ];"#)
        .expect_err("binding");
    assert!(err.to_string().contains("input.mouse.bindings[1]"), "{err}");
    let err = eval(r#"services.desktop.theme.colors.menuHover = "x";"#).expect_err("color");
    assert!(err.to_string().contains("theme.colors.menuHover"), "{err}");
}

#[test]
fn first_failure_follows_contract_order() {
    let all = r##"
  services.desktop = {
    background = { image = "wall.png"; fit = "zoom"; color = "blue"; };
    theme = { preset = "neon"; borderWidth = 99; colors.desktop = "#1"; };
    effects.dropShadow = { offsetX = 999; color = "x"; opacity = 999; };
    shell.font = { source = "ttf"; family = "sans"; scale = 0; weight = "thin"; };
    input.mouse = { bindings = [ "bad" "bad" ]; chordWindowMs = 999; };
    input.scroll.linesPerStep = 0;
  };
"##;
    assert_eq!(code(all), "E_DESKTOP_PATH");
    assert_eq!(
        code(r#"services.desktop.background = { fit = "zoom"; color = "blue"; };"#),
        "E_DESKTOP_FIT"
    );
    assert_eq!(
        code(r#"services.desktop.theme = { colors.windowFg = "x"; borderWidth = 99; };"#),
        "E_DESKTOP_COLOR"
    );
    assert_eq!(
        code(r#"services.desktop.effects.dropShadow = { radius = 65; color = "x"; };"#),
        "E_DESKTOP_SHADOW"
    );
    assert_eq!(
        code(r#"services.desktop.shell.font = { source = "plan9"; path = "/a.ttf"; scale = 0; };"#),
        "E_DESKTOP_PATH"
    );
    assert_eq!(
        code(r#"services.desktop.input.mouse.bindings = [ "bad" "left=button1" "left=button2" ];"#),
        "E_DESKTOP_BINDING"
    );
    assert_eq!(
        code("services.desktop.input = { mouse.chordWindowMs = 251; scroll.linesPerStep = 0; };"),
        "E_DESKTOP_CHORD_TIMING"
    );
}

#[test]
fn existing_invariants_precede_desktop_checks() {
    let long = "x".repeat(97);
    let body =
        format!(r#"boot.kernelParams = [ "{long}" ]; services.desktop.theme.preset = "neon";"#);
    assert_eq!(code(&body), "E_ARGV_LIMIT_128B");
}

#[test]
fn customization_is_validated_while_disabled() {
    assert_eq!(
        code(r##"services.desktop = { enable = false; theme.colors.menuBg = "#ggg"; };"##),
        "E_DESKTOP_COLOR"
    );
}

#[test]
fn unknown_keys_in_new_groups_are_structural() {
    for body in [
        "services.desktop.background.opacity = 50;",
        "services.desktop.theme.radius = 2;",
        r##"services.desktop.theme.colors.border = "#000000";"##,
        "services.desktop.effects.blur = true;",
        "services.desktop.effects.dropShadow.blur = 1;",
        "services.desktop.effects.windowOpacity.inactive = 1;",
        "services.desktop.shell.font.italic = true;",
        "services.desktop.shell.cursor = 1;",
        "services.desktop.input.keyboard.repeatMs = 30;",
        "services.desktop.input.mouse.accel = 2;",
        "services.desktop.input.scroll.smooth = true;",
        "services.desktop.input.scroll.wheel.speed = 2;",
        "services.desktop.input.scroll.wheel = { enable = false; horizontal = true; };",
        "services.desktop.ornaments.sparkle = true;",
        "services.desktop.ornaments.theme = \"moss\";",
    ] {
        let err = structural(body);
        assert!(err.to_string().contains("does not exist"), "{body}: {err}");
    }
}

#[test]
fn unknown_desktop_keys_are_structural() {
    for body in [
        r#"services.desktop.themes.preset = "dark";"#,
        "services.desktop.vdbar.height = 3;",
        "services.desktop.plumber.rules = [ ];",
    ] {
        let err = structural(body);
        assert!(err.to_string().contains("does not exist"), "{body}: {err}");
    }
}

#[test]
fn unknown_keys_under_false_conditions_are_structural() {
    for body in [
        "services.desktop.effects.dropShadow = lib.mkIf config.services.desktop.enable { blur = 3; };",
        r##"services.desktop.theme = lib.mkIf false { accent = "#ffffff"; };"##,
        r##"services.desktop = lib.mkIf false { theme.accent = "#ffffff"; };"##,
        r##"services.desktop = { enable = false; theme.colors = lib.mkIf false { accent = "#ffffff"; }; };"##,
        r##"services.desktop = lib.mkDefault (lib.mkIf false { theme.accent = "#ffffff"; });"##,
        r##"services.desktop = lib.mkIf false (lib.mkForce { theme.accent = "#ffffff"; });"##,
        r##"services.desktop = lib.mkIf false (lib.mkMerge [ { } { themes.preset = "dark"; } ]);"##,
        "services = lib.mkIf false { desktop.vdbar.height = 3; };",
        "services.desktop.input = lib.mkOverride 50 (lib.mkIf false { mouse.accel = 2; });",
        "services.desktop.input.scroll.wheel = lib.mkIf false { speed = 2; };",
        "services.desktop.ornaments = lib.mkIf false { sparkle = true; };",
        "services.desktop.ornaments = lib.mkIf false (lib.mkForce { theme = \"moss\"; });",
    ] {
        let err = structural(body);
        assert!(err.to_string().contains("does not exist"), "{body}: {err}");
    }
}

#[test]
fn known_keys_under_conditions_keep_their_meaning() {
    let disabled = raw(
        r#"services.desktop = { enable = false; theme = lib.mkIf false { preset = "dark"; borderWidth = 9; }; };"#,
    );
    let enabled = raw(
        r#"services.desktop = { enable = true; theme = lib.mkIf config.services.desktop.enable { preset = "dark"; borderWidth = 9; }; };"#,
    );
    assert_ne!(disabled, enabled);
    assert_eq!(
        enabled,
        raw(
            r#"services.desktop = { enable = true; theme = { preset = "dark"; borderWidth = 9; }; };"#
        )
    );
    assert_eq!(disabled, raw("services.desktop.enable = false;"));
}

#[test]
fn wrong_types_are_type_errors() {
    for body in [
        r#"services.desktop.theme.borderWidth = "4";"#,
        "services.desktop.theme.colors.desktop = 7;",
        r#"services.desktop.input.mouse.bindings = "left=button1";"#,
        "services.desktop.input.mouse.bindings = [ 1 ];",
        r#"services.desktop.effects.dropShadow.enable = "yes";"#,
        "services.desktop.background.image = /lib/wall/shore.png;",
        "services.desktop.background.fit = null;",
        "services.desktop.shell.font.antialias = null;",
        "services.desktop.theme = 3;",
        "services.desktop.theme.colors = [ ];",
        "services.desktop.effects.dropShadow.offsetX = { };",
        r#"services.desktop.input.scroll.wheel.enable = "no";"#,
        "services.desktop.input.scroll.wheel = true;",
        r#"services.desktop.ornaments.enable = "true";"#,
        r#"services.desktop.ornaments.dwellDelayMs = "10000";"#,
        "services.desktop.ornaments.growthTickMs = true;",
        "services.desktop.ornaments.defaultTheme = 1;",
        r#"services.desktop.ornaments.pillarLedges = false;"#,
        "services.desktop.ornaments.pillarFade = null;",
        r#"services.desktop.ornaments.vineSway = "yes";"#,
        "services.desktop.ornaments.enable = [ true ];",
        "services.desktop.ornaments = 3;",
    ] {
        structural(body);
    }
    for (body, path, expected) in [
        (
            r#"services.desktop.ornaments.enable = "true";"#,
            "services.desktop.ornaments.enable",
            "bool",
        ),
        (
            "services.desktop.ornaments.dwellDelayMs = \"10000\";",
            "services.desktop.ornaments.dwellDelayMs",
            "int",
        ),
        (
            "services.desktop.ornaments.defaultTheme = 1;",
            "services.desktop.ornaments.defaultTheme",
            "string",
        ),
        ("services.desktop.ornaments = 3;", "services.desktop.ornaments", "attrset"),
    ] {
        let err = structural(body);
        assert!(
            matches!(err, NixCfgError::TypeMismatch { ref attr_path, expected: found_expected, .. }
                if attr_path == path && found_expected == expected),
            "{body}: {err}"
        );
    }
    let err = structural("services.desktop.ornaments.sparkle = true;");
    assert!(
        matches!(err, NixCfgError::UnknownOption { ref attr_path, .. }
            if attr_path == "services.desktop.ornaments.sparkle"),
        "{err}"
    );
}

fn round_trip(body: &str) {
    let original = spec(body);
    let emitted = emit_configuration_nix(&original);
    let mut loader = MemoryLoader::new();
    loader.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
    loader.insert(ENTRY, emitted.as_str());
    let reparsed = evaluate_node_config(&loader, ENTRY, "x86_64")
        .unwrap_or_else(|err| panic!("emitted config failed: {err}\n{emitted}"))
        .spec;
    assert_eq!(original, reparsed, "{emitted}");
    assert_eq!(original.to_canonical_json(), reparsed.to_canonical_json());
}

#[test]
fn emitter_round_trips_enabled_and_disabled_customization() {
    round_trip("");
    round_trip(DESIGN_EXAMPLE);
    round_trip(
        &DESIGN_EXAMPLE
            .replace("enable = true;\n    background", "enable = false;\n    background"),
    );
    round_trip(r#"services.desktop.input.scroll.linesPerStep = "page";"#);
    round_trip(
        r#"services.desktop = { enable = true; vdbar.localWorkspaces = 9; autoLaunch = [ ]; };"#,
    );
    round_trip("services.desktop.vdbar.enable = false;");
    round_trip("services.desktop.input.scroll.wheel.enable = false;");
}

#[test]
fn wheel_enable_defaults_on_and_emits_only_when_off() {
    assert!(raw("").scroll_wheel_enable);
    assert!(raw("services.desktop.input.scroll.wheel.enable = true;").scroll_wheel_enable);
    let off = spec("services.desktop.input.scroll.wheel.enable = false;");
    assert!(!off.services.desktop.settings.scroll.wheel_enable);
    assert!(desktop_json(&off).contains(r#""wheel":{"enable":false}"#));
    let emitted = emit_configuration_nix(&off);
    assert!(
        emitted.contains("    desktop = {\n      input.scroll.wheel.enable = false;\n    };"),
        "{emitted}"
    );
    assert!(!emit_configuration_nix(&spec("")).contains("wheel"));
}

#[test]
fn emitter_only_writes_nondefault_leaves() {
    let emitted = emit_configuration_nix(&spec(""));
    assert!(!emitted.contains("desktop"), "{emitted}");
    let emitted =
        emit_configuration_nix(&spec("services.desktop.effects.dropShadow.offsetY = -6;"));
    assert!(
        emitted.contains("    desktop = {\n      effects.dropShadow.offsetY = -6;\n    };"),
        "{emitted}"
    );
    assert!(!emitted.contains("offsetX"), "{emitted}");
    assert!(!emitted.contains("theme"), "{emitted}");
}

#[test]
fn emitter_escapes_long_quoted_paths() {
    let mut path = String::from("/lib/wall/\\\"q\\\" ${x} dir/café über");
    while path.len() < 1000 {
        path.push_str("/seg");
    }
    let image = format!("{path}/end.png");
    let font = format!("{path}/end.font");
    let body = format!(
        "services.desktop.background.image = \"{}\";\n  services.desktop.shell.font = {{ source = \"plan9\"; path = \"{}\"; }};",
        image.replace("${", "\\${"),
        font.replace("${", "\\${"),
    );
    let node = spec(&body);
    let stored = node.services.desktop.settings.background.image.clone().unwrap();
    assert!(stored.contains("\"q\" ${x} dir/café über"));
    assert!(stored.len() <= 1024);
    round_trip(&body);
}

#[test]
fn frozen_reevaluation_equals_original() {
    for body in [DESIGN_EXAMPLE, r#"services.desktop.input.scroll.linesPerStep = "page";"#] {
        let generation = eval(body).unwrap();
        let mut loader = MemoryLoader::new();
        loader.insert(ENTRY, generation.frozen_nix.as_str());
        let refrozen = evaluate_node_config(&loader, ENTRY, "x86_64")
            .unwrap_or_else(|err| panic!("frozen failed: {err}\n{}", generation.frozen_nix));
        assert_eq!(refrozen.spec, generation.spec);
        assert_eq!(refrozen.generation_blake3, generation.generation_blake3);
    }
}

#[test]
fn lossless_patches_edit_nested_and_dotted_desktop_leaves() {
    let source = r##"# operator header
{ config, lib, ... }:
{
  networking = { sysname = "desk"; domain = "glenda.r9"; };
  mesh.authority = { enable = true; mode = "standalone"; };
  services.desktop = {
    enable = true; # keep me
    theme = {
      # palette choice
      preset = "dark";
    };
    effects.dropShadow.offsetX = 4;
  };
  system.stateVersion = "2026.12";
}
"##;
    let patched = patch_nix_attr_lossless(
        source,
        &["services", "desktop", "effects", "dropShadow", "offsetX"],
        &NixValue::Int(-7),
    )
    .unwrap();
    let patched = patch_nix_attr_lossless(
        &patched,
        &["services", "desktop", "theme", "colors", "cursor"],
        &NixValue::Str("#FFCA68".to_owned()),
    )
    .unwrap();
    let patched = patch_nix_attr_lossless(
        &patched,
        &["services", "desktop", "input", "scroll", "linesPerStep"],
        &NixValue::Str("page".to_owned()),
    )
    .unwrap();
    let patched = patch_nix_attr_lossless(
        &patched,
        &["services", "desktop", "input", "mouse", "bindings"],
        &NixValue::List(vec![NixValue::Str("ctrl+right=button2".to_owned())]),
    )
    .unwrap();
    assert!(patched.starts_with("# operator header\n"));
    assert!(patched.contains("enable = true; # keep me"));
    assert!(patched.contains("      # palette choice\n      preset = \"dark\";\n      colors.cursor = \"#FFCA68\";\n    };"));
    assert!(patched.contains("effects.dropShadow.offsetX = -7;"));
    assert!(patched.contains("input.scroll.linesPerStep = \"page\";"));
    let mut loader = MemoryLoader::new();
    loader.insert(ENTRY, patched.as_str());
    let node = evaluate_node_config(&loader, ENTRY, "x86_64").unwrap().spec;
    let r = node.services.desktop.settings.to_raw();
    assert_eq!(r.shadow_offset_x, -7);
    assert_eq!(r.theme_colors.get(&ColorRole::Cursor).map(String::as_str), Some("#FFCA68"));
    assert_eq!(r.scroll_lines_per_step, RawScrollStep::Str("page".to_owned()));
    assert_eq!(r.mouse_bindings, ["ctrl+right=button2"]);
}

#[test]
fn startup_windows_project_types_and_canonical_json() {
    let node = spec(r##"
  services.desktop = {
    enable = true;
    startupWindows = [
      { command = "acme -a b"; x = "left+4"; y = "top"; width = "50%"; height = "full-10";
        label = "term"; workspace = 2; }
      { command = "rc"; x = 10; y = -5; width = 320; height = "100%"; }
    ];
  };
"##);
    let windows = &node.services.desktop.startup_windows;
    assert_eq!(
        windows,
        &vec![
            StartupWindow {
                command: "acme -a b".into(),
                x: GeometryValue::Text("left+4".into()),
                y: GeometryValue::Text("top".into()),
                width: GeometryValue::Text("50%".into()),
                height: GeometryValue::Text("full-10".into()),
                label: Some("term".into()),
                workspace: 2,
            },
            StartupWindow {
                command: "rc".into(),
                x: GeometryValue::Px(10),
                y: GeometryValue::Px(-5),
                width: GeometryValue::Px(320),
                height: GeometryValue::Text("100%".into()),
                label: None,
                workspace: 0,
            },
        ]
    );
    let json = desktop_json(&node);
    assert!(
        json.contains(concat!(
            r##""startupWindows":[{"command":"acme -a b","height":"full-10","label":"term","width":"50%","workspace":2,"x":"left+4","y":"top"},"##,
            r##"{"command":"rc","height":"100%","label":null,"width":320,"workspace":0,"x":10,"y":-5}]"##
        )),
        "{json}"
    );
    assert!(!desktop_json(&spec("")).contains("startupWindows"));
}

#[test]
fn startup_window_type_errors_and_missing_fields_are_structural() {
    let err = structural(r#"services.desktop.startupWindows = "x";"#);
    assert!(
        matches!(err, NixCfgError::TypeMismatch { ref attr_path, .. }
        if attr_path == "services.desktop.startupWindows"),
        "{err}"
    );
    let err = structural("services.desktop.startupWindows = [ 1 ];");
    assert!(
        matches!(err, NixCfgError::TypeMismatch { ref attr_path, expected, .. }
        if attr_path == "services.desktop.startupWindows[0]" && expected == "attrset"),
        "{err}"
    );
    for (field, body) in [
        (
            "command",
            r#"services.desktop.startupWindows = [ { x = 0; y = 0; width = 1; height = 1; } ];"#,
        ),
        (
            "x",
            r#"services.desktop.startupWindows = [ { command = "rc"; y = 0; width = 1; height = 1; } ];"#,
        ),
        (
            "y",
            r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; width = 1; height = 1; } ];"#,
        ),
        (
            "width",
            r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; height = 1; } ];"#,
        ),
        (
            "height",
            r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; } ];"#,
        ),
    ] {
        let err = structural(body);
        let path = format!("services.desktop.startupWindows[0].{field}");
        assert!(
            matches!(err, NixCfgError::TypeMismatch { ref attr_path, .. } if *attr_path == path),
            "{field}: {err}"
        );
    }
    for (body, path) in [
        (
            r#"services.desktop.startupWindows = [ { command = "rc"; x = true; y = 0; width = 1; height = 1; } ];"#,
            "services.desktop.startupWindows[0].x",
        ),
        (
            r#"services.desktop.startupWindows = [ { command = 7; x = 0; y = 0; width = 1; height = 1; } ];"#,
            "services.desktop.startupWindows[0].command",
        ),
        (
            r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; label = 3; } ];"#,
            "services.desktop.startupWindows[0].label",
        ),
        (
            r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = "desk"; } ];"#,
            "services.desktop.startupWindows[0].workspace",
        ),
    ] {
        let err = structural(body);
        assert!(
            matches!(err, NixCfgError::TypeMismatch { ref attr_path, .. } if attr_path == path),
            "{path}: {err}"
        );
    }
    let err = structural(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; bogus = 1; } ];"#,
    );
    assert!(
        matches!(err, NixCfgError::UnknownOption { ref attr_path, .. }
        if attr_path == "services.desktop.startupWindows[0].bogus"),
        "{err}"
    );
    assert!(err.to_string().contains("does not exist"), "{err}");
}

#[test]
fn startup_window_invariants_and_first_failure_order() {
    let invalid = |body: &str, path: &str| {
        let err = eval(body).expect_err(body);
        assert_eq!(err.schema_code(), Some("E_DESKTOP_STARTUP_WINDOW"), "{body}: {err}");
        assert!(err.to_string().contains(path), "{body}: {err}");
    };
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = "left+16385"; y = 0; width = 1; height = 1; } ];"#,
        "startupWindows[0].x",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = "top+01"; width = 1; height = 1; } ];"#,
        "startupWindows[0].y",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = "0%"; height = 1; } ];"#,
        "startupWindows[0].width",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = "full+16385"; } ];"#,
        "startupWindows[0].height",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = ""; x = 0; y = 0; width = 1; height = 1; } ];"#,
        "startupWindows[0].command",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; label = "a\tb"; } ];"#,
        "startupWindows[0].label",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = -1; } ];"#,
        "startupWindows[0].workspace",
    );
    invalid(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = 65; } ];"#,
        "startupWindows[0].workspace",
    );
    let mut many = String::from("services.desktop.startupWindows = [\n");
    for i in 0..33 {
        many.push_str(&format!(
            "  {{ command = \"w{i}\"; x = 0; y = 0; width = 1; height = 1; }}\n"
        ));
    }
    many.push_str("];");
    invalid(&many, "startupWindows");
    assert_eq!(
        code(r#"services.desktop = { startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = 65; } ]; theme.borderWidth = 17; };"#),
        "E_DESKTOP_BORDER"
    );
    assert_eq!(
        code(r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = "full+16385"; height = 1; workspace = 64; label = "ok"; } ];"#),
        "E_DESKTOP_STARTUP_WINDOW"
    );
    let valid = spec(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = "right-3"; y = "bottom+2"; width = "full"; height = 100%; label = null; workspace = 64; } ];"#,
    );
    assert_eq!(valid.services.desktop.startup_windows[0].workspace, 64);
}

#[test]
fn startup_windows_emit_and_round_trip() {
    let body = r##"services.desktop = {
    enable = true;
    startupWindows = [
      { command = "acme -a b"; x = "left+4"; y = "top"; width = "50%"; height = "full-10";
        label = "term"; workspace = 2; }
      { command = "rc"; x = 10; y = -5; width = 320; height = "100%"; }
    ];
  };"##;
    let node = spec(body);
    let emitted = emit_configuration_nix(&node);
    assert!(
        emitted.contains(concat!(
            "      startupWindows = [\n",
            "        { command = \"acme -a b\"; x = \"left+4\"; y = \"top\"; width = \"50%\"; height = \"full-10\"; label = \"term\"; workspace = 2; }\n",
            "        { command = \"rc\"; x = 10; y = -5; width = 320; height = \"100%\"; }\n",
            "      ];\n"
        )),
        "{emitted}"
    );
    round_trip(body);
    let disabled = spec(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; } ];"#,
    );
    let emitted = emit_configuration_nix(&disabled);
    assert!(emitted.contains("    desktop = {\n      startupWindows = ["), "{emitted}");
    assert!(!emit_configuration_nix(&spec("")).contains("startupWindows"));
    round_trip(
        r#"services.desktop.startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; } ];"#,
    );
}

#[test]
fn startup_window_parity_fixtures_evaluate_and_reject() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("repo root")
        .join("gates/nixcfg/fixtures");
    let path = root.join("valid-desktop-startup-windows.nix");
    let evaluated = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        path.to_str().unwrap(),
        "x86_64",
    )
    .expect("valid startup fixture");
    let json = desktop_json(&evaluated.spec);
    assert!(
        json.contains(concat!(
            r##""startupWindows":[{"command":"acme -a b","height":"full","label":"acme","width":"100%","workspace":0,"x":"left+0","y":"top+0"},"##,
            r##"{"command":"rc","height":"full-10","label":"term","width":"50%","workspace":2,"x":"center-100","y":"middle+50"},"##,
            r##"{"command":"stats","height":"1%","label":null,"width":"full+16384","workspace":4,"x":"right+16384","y":"bottom-16384"},"##
        )),
        "{json}"
    );
    assert!(
        json.contains(
            r##"{"command":"rc","height":16384,"label":null,"width":1,"workspace":0,"x":-16384,"y":16384}"##
        ),
        "{json}"
    );
    for (fixture, expected) in [
        ("invalid-desktop-startup-command.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-x-offset.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-width-percent.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-label.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-workspace.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-count.nix", "E_DESKTOP_STARTUP_WINDOW"),
        ("invalid-desktop-startup-first-order.nix", "E_DESKTOP_BORDER"),
    ] {
        let path = root.join(fixture);
        let err = r9_nixcfg::evaluate_node_config(
            &r9_nixcfg::StdFsLoader,
            path.to_str().unwrap(),
            "x86_64",
        )
        .expect_err(fixture);
        assert_eq!(err.schema_code(), Some(expected), "{fixture}: {err}");
    }
}

#[test]
fn ornament_defaults_bounds_and_typed_projection() {
    let defaults = spec("").services.desktop.settings.ornaments;
    assert!(!defaults.enable);
    assert_eq!(defaults.dwell_delay_ms, 10000);
    assert_eq!(defaults.growth_tick_ms, 125);
    assert_eq!(defaults.default_theme, OrnamentTheme::ByLabel);
    assert_eq!(defaults.pillar_ledges, PillarLedges::Windows);
    assert_eq!(defaults.pillar_fade, PillarFade::BayerDither);
    assert!(!defaults.vine_sway);

    let node = spec(r##"
  services.desktop.ornaments = {
    enable = true;
    dwellDelayMs = 3600000;
    growthTickMs = 2000;
    defaultTheme = "filigree";
    pillarLedges = "screen-bottom";
    pillarFade = "smooth-alpha";
    vineSway = true;
  };
"##);
    let ornaments = node.services.desktop.settings.ornaments.clone();
    assert!(ornaments.enable);
    assert_eq!(ornaments.dwell_delay_ms, 3_600_000);
    assert_eq!(ornaments.growth_tick_ms, 2000);
    assert_eq!(ornaments.default_theme, OrnamentTheme::Filigree);
    assert_eq!(ornaments.pillar_ledges, PillarLedges::ScreenBottom);
    assert_eq!(ornaments.pillar_fade, PillarFade::SmoothAlpha);
    assert!(ornaments.vine_sway);
    let json = desktop_json(&node);
    assert!(
        json.contains(r#""ornaments":{"defaultTheme":"filigree","dwellDelayMs":3600000,"enable":true,"growthTickMs":2000,"pillarFade":"smooth-alpha","pillarLedges":"screen-bottom","vineSway":true}"#),
        "{json}"
    );

    let min = spec(
        "services.desktop.ornaments = { dwellDelayMs = 0; growthTickMs = 10; defaultTheme = \"moss\"; pillarLedges = \"windows\"; pillarFade = \"bayer-dither\"; };",
    )
    .services
    .desktop
    .settings
    .ornaments;
    assert_eq!((min.dwell_delay_ms, min.growth_tick_ms), (0, 10));
    assert_eq!(min.default_theme, OrnamentTheme::Moss);

    for (theme, parsed) in [
        ("moss", OrnamentTheme::Moss),
        ("pillars", OrnamentTheme::Pillars),
        ("serifs", OrnamentTheme::Serifs),
        ("filigree", OrnamentTheme::Filigree),
        ("by-label", OrnamentTheme::ByLabel),
    ] {
        let ornaments = spec(&format!(r#"services.desktop.ornaments.defaultTheme = "{theme}";"#))
            .services
            .desktop
            .settings
            .ornaments;
        assert_eq!(ornaments.default_theme, parsed, "{theme}");
    }
}

#[test]
fn ornament_invariants_report_paths_and_first_failure_order() {
    let invalid = |body: &str, expected_code: &str, expected_path: &str| {
        let err = eval(body).expect_err(body);
        assert_eq!(err.schema_code(), Some(expected_code), "{body}: {err}");
        assert!(err.to_string().contains(expected_path), "{body}: {err}");
    };
    invalid(
        "services.desktop.ornaments.dwellDelayMs = -1;",
        "E_DESKTOP_ORNAMENT_TIMING",
        "ornaments.dwellDelayMs",
    );
    invalid(
        "services.desktop.ornaments.dwellDelayMs = 3600001;",
        "E_DESKTOP_ORNAMENT_TIMING",
        "ornaments.dwellDelayMs",
    );
    invalid(
        "services.desktop.ornaments.growthTickMs = 9;",
        "E_DESKTOP_ORNAMENT_TIMING",
        "ornaments.growthTickMs",
    );
    invalid(
        "services.desktop.ornaments.growthTickMs = 2001;",
        "E_DESKTOP_ORNAMENT_TIMING",
        "ornaments.growthTickMs",
    );
    for theme in ["neon", "By-Label", ""] {
        invalid(
            &format!(r#"services.desktop.ornaments.defaultTheme = "{theme}";"#),
            "E_DESKTOP_ORNAMENT_THEME",
            "ornaments.defaultTheme",
        );
    }
    invalid(
        r#"services.desktop.ornaments.pillarLedges = "ceiling";"#,
        "E_DESKTOP_ORNAMENT_PILLAR",
        "ornaments.pillarLedges",
    );
    invalid(
        r#"services.desktop.ornaments.pillarFade = "alpha";"#,
        "E_DESKTOP_ORNAMENT_PILLAR",
        "ornaments.pillarFade",
    );
    invalid(
        r##"services.desktop = { enable = false; ornaments = { enable = false; defaultTheme = "neon"; }; };"##,
        "E_DESKTOP_ORNAMENT_THEME",
        "ornaments.defaultTheme",
    );

    assert_eq!(
        code("services.desktop = { ornaments = { dwellDelayMs = 3600001; growthTickMs = 1; defaultTheme = \"neon\"; pillarLedges = \"bad\"; }; };"),
        "E_DESKTOP_ORNAMENT_TIMING"
    );
    assert_eq!(
        code("services.desktop = { ornaments = { growthTickMs = 2001; defaultTheme = \"neon\"; }; };"),
        "E_DESKTOP_ORNAMENT_TIMING"
    );
    assert_eq!(
        code("services.desktop = { ornaments = { defaultTheme = \"neon\"; pillarLedges = \"bad\"; }; };"),
        "E_DESKTOP_ORNAMENT_THEME"
    );
    assert_eq!(
        code(r#"services.desktop = { ornaments.pillarLedges = "bad"; startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = 65; } ]; };"#),
        "E_DESKTOP_ORNAMENT_PILLAR"
    );
    assert_eq!(
        code("services.desktop = { input.scroll.linesPerStep = 0; ornaments.dwellDelayMs = -1; };"),
        "E_DESKTOP_SCROLL"
    );
}

#[test]
fn ornament_emitter_writes_enabled_and_dormant_nondefaults() {
    let emitted = emit_configuration_nix(&spec(""));
    assert!(!emitted.contains("ornaments"), "{emitted}");

    let dormant_body = r#"
  services.desktop = {
    enable = false;
    ornaments = {
      enable = false;
      dwellDelayMs = 250;
      growthTickMs = 50;
      defaultTheme = "pillars";
      pillarLedges = "screen-bottom";
      pillarFade = "smooth-alpha";
      vineSway = true;
    };
  };
"#;
    let dormant = spec(dormant_body);
    let emitted = emit_configuration_nix(&dormant);
    assert!(
        emitted.contains("    desktop = {\n      ornaments.dwellDelayMs = 250;\n      ornaments.growthTickMs = 50;\n      ornaments.defaultTheme = \"pillars\";\n      ornaments.pillarLedges = \"screen-bottom\";\n      ornaments.pillarFade = \"smooth-alpha\";\n      ornaments.vineSway = true;\n    };"),
        "{emitted}"
    );
    assert!(!emitted.contains("ornaments.enable"), "{emitted}");
    round_trip(dormant_body);

    let enabled_body = r#"
  services.desktop = {
    enable = true;
    ornaments = {
      enable = true;
      dwellDelayMs = 250;
      growthTickMs = 50;
      defaultTheme = "pillars";
      pillarLedges = "screen-bottom";
      pillarFade = "smooth-alpha";
      vineSway = true;
    };
  };
"#;
    let enabled = spec(enabled_body);
    let emitted = emit_configuration_nix(&enabled);
    assert!(emitted.contains("ornaments.enable = true;"), "{emitted}");
    round_trip(enabled_body);

    let defaults_body = r#"
  services.desktop = {
    enable = true;
    ornaments = {
      enable = false;
      dwellDelayMs = 10000;
      growthTickMs = 125;
      defaultTheme = "by-label";
      pillarLedges = "windows";
      pillarFade = "bayer-dither";
      vineSway = false;
    };
  };
"#;
    let emitted = emit_configuration_nix(&spec(defaults_body));
    assert!(!emitted.contains("ornaments"), "{emitted}");
    round_trip(defaults_body);
}

#[test]
fn ornament_parity_fixtures_evaluate_and_reject() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("repo root")
        .join("gates/nixcfg/fixtures");
    for fixture in [
        "valid-desktop-ornaments-enabled.nix",
        "valid-desktop-ornaments-bounds.nix",
        "valid-desktop-ornaments-dormant.nix",
    ] {
        let path = root.join(fixture);
        for arch in ["x86_64", "aarch64"] {
            r9_nixcfg::evaluate_node_config(
                &r9_nixcfg::StdFsLoader,
                path.to_str().unwrap(),
                arch,
            )
            .unwrap_or_else(|err| panic!("{fixture} ({arch}): {err}"));
        }
    }
    let enabled = r9_nixcfg::evaluate_node_config(
        &r9_nixcfg::StdFsLoader,
        root.join("valid-desktop-ornaments-enabled.nix").to_str().unwrap(),
        "x86_64",
    )
    .expect("enabled ornament fixture");
    assert!(enabled.spec.services.desktop.enable);
    let ornaments = &enabled.spec.services.desktop.settings.ornaments;
    assert!(ornaments.enable);
    assert_eq!(ornaments.dwell_delay_ms, 250);
    assert_eq!(ornaments.growth_tick_ms, 50);
    assert_eq!(ornaments.default_theme, OrnamentTheme::Pillars);
    assert_eq!(ornaments.pillar_ledges, PillarLedges::ScreenBottom);
    assert_eq!(ornaments.pillar_fade, PillarFade::SmoothAlpha);
    assert!(ornaments.vine_sway);

    for (fixture, expected) in [
        ("invalid-desktop-ornaments-dwell-negative.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-dwell-high.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-tick-zero.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-tick-high.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-theme.nix", "E_DESKTOP_ORNAMENT_THEME"),
        ("invalid-desktop-ornaments-pillar-ledges.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
        ("invalid-desktop-ornaments-pillar-fade.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
        ("invalid-desktop-ornaments-first-timing-theme.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-first-tick-theme.nix", "E_DESKTOP_ORNAMENT_TIMING"),
        ("invalid-desktop-ornaments-first-theme-pillar.nix", "E_DESKTOP_ORNAMENT_THEME"),
        ("invalid-desktop-ornaments-first-pillar-startup.nix", "E_DESKTOP_ORNAMENT_PILLAR"),
        ("invalid-desktop-ornaments-first-scroll-timing.nix", "E_DESKTOP_SCROLL"),
        ("invalid-desktop-ornaments-disabled.nix", "E_DESKTOP_ORNAMENT_THEME"),
    ] {
        let path = root.join(fixture);
        let err = r9_nixcfg::evaluate_node_config(
            &r9_nixcfg::StdFsLoader,
            path.to_str().unwrap(),
            "x86_64",
        )
        .expect_err(fixture);
        assert_eq!(err.schema_code(), Some(expected), "{fixture}: {err}");
    }
}
