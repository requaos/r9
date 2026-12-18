use bar::{
    Placement, StatusModel, bar_rect, format_date, format_line, parse_args,
    parse_swap, parse_sysstat, placement_rect, render_bar, sysstat_load_delta,
};
use r9_draw::Rectangle;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn cli_defaults_are_bottom_right_compact() {
    let opts = parse_args(&args(&[])).unwrap();
    assert_eq!(opts.placement, Placement::Br);
    assert!(!opts.bottom_bar);
    assert_eq!(opts.separator, " | ");
    assert!(opts.date_format.contains("%H"));
    assert_eq!(opts.width, None);
}

#[test]
fn cli_parses_every_flag() {
    let opts = parse_args(&args(&[
        "-b", "-d", "%H:%M", "-s", " : ", "-w", "320",
    ]))
    .unwrap();
    assert!(opts.bottom_bar);
    assert_eq!(opts.placement, Placement::Bottom);
    assert_eq!(opts.date_format, "%H:%M");
    assert_eq!(opts.separator, " : ");
    assert_eq!(opts.width, Some(320));

    let opts = parse_args(&args(&["-p", "tl"])).unwrap();
    assert_eq!(opts.placement, Placement::Tl);
    assert!(!opts.bottom_bar);
}

#[test]
fn cli_rejects_bad_input() {
    assert!(parse_args(&args(&["-p", "nope"])).is_err());
    assert!(parse_args(&args(&["-w", "abc"])).is_err());
    assert!(parse_args(&args(&["-w"])).is_err());
    assert!(parse_args(&args(&["-x"])).is_err());
}

#[test]
fn date_formats_known_epochs() {
    assert_eq!(format_date(0, "%Y-%m-%d %H:%M:%S"), "1970-01-01 00:00:00");
    assert_eq!(
        format_date(1_700_000_000, "%Y-%m-%d %H:%M:%S"),
        "2023-11-14 22:13:20"
    );
    assert_eq!(format_date(1_700_000_000, "%a %b %d %H:%M"), "Tue Nov 14 22:13");
    assert_eq!(format_date(0, "100%% %H"), "100% 00");
}

#[test]
fn sysstat_parses_and_formats_load_percent() {
    let text = "\
           0          10          20          30          40           0           5         450          60          10
           1          15          25          35          45           0           7         450          60          10
";
    let sample = parse_sysstat(text).unwrap();
    assert_eq!(sample.cpus, 2);
    assert_eq!(sample.load_percent(), 45);

    let prev = parse_sysstat(
        "\
           0           1           1           1           1           0           1         100          90           1
",
    )
    .unwrap();
    let curr = parse_sysstat(
        "\
           0          50          50          50          50           0           5         800          20           1
",
    )
    .unwrap();
    assert_eq!(sysstat_load_delta(&prev, &curr), Some(80));
    assert_eq!(sysstat_load_delta(&curr, &curr), None);
    assert_eq!(parse_sysstat(""), None);
    assert_eq!(parse_sysstat("not numbers"), None);
}

#[test]
fn swap_parses_ram_and_swap_percentages() {
    let text = "\
4294967296 memory
4096 pagesize
1234 kernel
250/1000 user
10/100 swap
20/40 kernel malloc
0/0 kernel draw
";
    let usage = parse_swap(text).unwrap();
    assert_eq!(usage.ram_pct, 25);
    assert_eq!(usage.swap_pct, 10);
    assert_eq!(parse_swap("nonsense\n"), None);
    assert_eq!(parse_swap("0/0 user\n0/0 swap\n").unwrap().ram_pct, 0);
}

#[test]
fn status_line_formats_all_segments_and_stdin_override() {
    let opts = parse_args(&args(&["-d", "%Y-%m-%d %H:%M:%S"])).unwrap();
    let mut model = StatusModel::default();
    model.sysname = "glenda".into();
    model.time_secs = 0;
    model.load_pct = Some(42);
    model.ram_pct = Some(25);
    model.swap_pct = Some(10);
    assert_eq!(
        format_line(&model, &opts),
        "1970-01-01 00:00:00 | glenda | cpu 42% | ram 25% | swap 10%"
    );

    model.set_stdin_line("music: playing");
    assert_eq!(
        format_line(&model, &opts),
        "1970-01-01 00:00:00 | glenda | cpu 42% | ram 25% | swap 10% | music: playing"
    );
    model.set_stdin_line("music: paused");
    let line = format_line(&model, &opts);
    assert!(line.ends_with(" | music: paused"));
    assert!(!line.contains("playing"));

    model.set_stdin_line("   ");
    assert_eq!(
        format_line(&model, &opts),
        "1970-01-01 00:00:00 | glenda | cpu 42% | ram 25% | swap 10%"
    );
}

#[test]
fn model_reads_sysstat_swap_and_sysname_deterministically() {
    let mut model = StatusModel::default();
    model.apply_sysstat(
        "\
           0           1           1           1           1           0           1         500          50           0
",
    );
    assert_eq!(model.load_pct, Some(50));
    model.apply_swap("100/400 user\n5/50 swap\n");
    assert_eq!(model.ram_pct, Some(25));
    assert_eq!(model.swap_pct, Some(10));
    model.set_sysname("cpu\n");
    assert_eq!(model.sysname, "cpu");
}

#[test]
fn placement_geometry_covers_all_six_positions() {
    let screen = Rectangle::from_coords(0, 0, 1000, 800);
    let cases = [
        (Placement::Tl, (0, 0, 300, 24)),
        (Placement::Tr, (700, 0, 1000, 24)),
        (Placement::Bl, (0, 776, 300, 800)),
        (Placement::Br, (700, 776, 1000, 800)),
        (Placement::Top, (0, 0, 1000, 24)),
        (Placement::Bottom, (0, 776, 1000, 800)),
    ];
    for (placement, (x0, y0, x1, y1)) in cases {
        let r = placement_rect(placement, screen, 300, 24);
        assert_eq!(r, Rectangle::from_coords(x0, y0, x1, y1), "{placement:?}");
    }
}

#[test]
fn bar_rect_respects_width_flag_and_bottom_full_width() {
    let screen = Rectangle::from_coords(0, 0, 1000, 800);

    let opts = parse_args(&args(&["-p", "tr", "-w", "240"])).unwrap();
    assert_eq!(
        bar_rect(&opts, screen, 500, 20),
        Rectangle::from_coords(760, 0, 1000, 20)
    );

    let opts = parse_args(&args(&["-b"])).unwrap();
    let r = bar_rect(&opts, screen, 123, 20);
    assert_eq!(r, Rectangle::from_coords(0, 780, 1000, 800));
}

#[test]
fn render_bar_produces_rgba_with_ink_pixels() {
    let bg = bar::BACKGROUND_RGBA;
    let blank = render_bar("", 40, 16);
    assert_eq!(blank.len(), 40 * 16 * 4);
    assert!(blank.chunks_exact(4).all(|p| p == bg));

    let rendered = render_bar("cpu 42%", 120, 16);
    assert_eq!(rendered.len(), 120 * 16 * 4);
    assert!(rendered.chunks_exact(4).any(|p| p != bg));
    assert!(rendered.chunks_exact(4).all(|p| p[3] == 255));
    assert_ne!(rendered, render_bar("ram 25%", 120, 16));

    assert_eq!(render_bar("x", 0, 16).len(), 0);
    assert_eq!(render_bar("x", 10, 0).len(), 0);
}
