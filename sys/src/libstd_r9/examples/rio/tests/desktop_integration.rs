//! Native desktop integration: classic pixel goldens captured from the
//! pre-integration renderer, role-only preset differences, compositor
//! counters, pointer capture and wheel routing, the chord/reset pipeline,
//! console editing and configuration swaps.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    ColorRole, DesktopFile, GeometryValue, LaunchMeta, MouseBinding, Palette, Preset,
    RawDesktopSettings, ResolvedDesktop, StartupWindow, decode, encode, resolve, validate,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{MouseEvent, PointerSample, ResetCause};
use rio::config::{CfgRoot, ConfigFs, ConfigWatcher, OfferOutcome, Selection, Snapshot, select};
use rio::console_layout::ConsoleLayout;
use rio::desktop::{
    DesktopAction, DesktopStyle, DragMode, PointerInput, PreparedStyle, SceneRenderer,
    WindowedDesktop, apply_activation, pointer_image, prepare_style,
};
use rio::effects::{Counters, px};
use r9_gpui::theme::Theme;
use rio::wallpaper::FsAssets;
use rio::window::WinId;

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 480, 320);

// FNV-1a over RGBA bytes of the pre-integration `render_desktop` output.
const GOLDEN_WINDOWS: u64 = 0x3275_1587_00b0_fd25;
const GOLDEN_SWEEP: u64 = 0x19b0_dfca_18d6_3d15;
// The menu scene with the rows where the new `Reload` item and the moved
// bottom border sit masked out (old full-frame hash: 0x6343_1912_b9ef_0bf4).
const GOLDEN_MENU_MASKED: u64 = 0x274b_370e_6325_4854;
const MENU_MASK: Rectangle = Rectangle::from_coords(5, 117, 129, 141);

fn fnv_masked(img: &Image, mask: Option<Rectangle>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (i, p) in img.pixels.iter().enumerate() {
        let at = Point::new((i % img.width as usize) as i32, (i / img.width as usize) as i32);
        if mask.is_some_and(|m| m.contains(at)) {
            continue;
        }
        for b in [p.r, p.g, p.b, p.a] {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
}

struct Scene {
    desk: WindowedDesktop,
    w1: WinId,
    w2: WinId,
    w3: WinId,
}

fn scene_with(style: DesktopStyle) -> Scene {
    let (mut desk, w1) = WindowedDesktop::with_style(SCREEN, style);
    let history: String = (0..14).map(|n| format!("line {n} of the first shell\n")).collect();
    desk.apply_shell_output(w1, &history);
    desk.apply_shell_output(w1, "a long line that wraps across the narrow console grid twice over\nterm% ");
    desk.terms.get_mut(&w1).unwrap().scrollback = 2;
    let w3 = desk.alloc_term_window(Some(Rectangle::from_coords(10, 200, 140, 300)));
    desk.terms.get_mut(&w3).unwrap().gui_active = true;
    let w2 = desk.alloc_term_window(Some(Rectangle::from_coords(200, 120, 460, 300)));
    let out: String = (0..30).map(|n| format!("{n}: ok\n")).collect();
    desk.apply_shell_output(w2, &out);
    desk.apply_shell_output(w2, "term% ");
    for ch in "echo hi".chars() {
        desk.handle_rune(ch);
    }
    Scene { desk, w1, w2, w3 }
}

fn classic_scene() -> Scene {
    scene_with(DesktopStyle::classic())
}

fn renderer_for(desk: &WindowedDesktop) -> SceneRenderer<FsAssets> {
    let PreparedStyle { font, .. } = prepare_style(&desk.style.resolved, &StdFontSource);
    SceneRenderer::new(FsAssets, font, &desk.style.theme)
}

fn render_counted(desk: &WindowedDesktop) -> (Image, Counters) {
    let mut renderer = renderer_for(desk);
    let mut img = Image::new(1, 1);
    renderer.render(&mut img, desk);
    (img, renderer.compositor.counters)
}

fn render(desk: &WindowedDesktop) -> Image {
    render_counted(desk).0
}

fn menu_scene() -> Scene {
    let mut s = classic_scene();
    s.desk.handle_mouse(mouse(5, 5, 4));
    let r = s.desk.menu.as_ref().unwrap().origin;
    s.desk.handle_mouse(mouse(r.x + 10, r.y + 2 + 22 + 8, 4));
    s
}

fn sweep_scene() -> Scene {
    let mut s = classic_scene();
    s.desk.wm.hide_window(s.w3);
    s.desk.handle_mouse(mouse(5, 5, 4));
    let r = s.desk.menu.as_ref().unwrap().origin;
    s.desk.handle_mouse(mouse(r.x + 10, r.y + 8, 0));
    s.desk.handle_mouse(mouse(20, 20, 4));
    s.desk.handle_mouse(mouse(300, 200, 4));
    s
}

fn dump(name: &str, img: &Image) {
    if let Some(dir) = std::env::var_os("RIO_DUMP_GOLDENS") {
        let mut ppm = format!("P6 {} {} 255\n", img.width, img.height).into_bytes();
        img.pixels.iter().for_each(|p| ppm.extend([p.r, p.g, p.b]));
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), ppm).unwrap();
    }
}

#[test]
fn classic_goldens_match_pre_integration_pixels() {
    let (windows, menu, sweep) =
        (render(&classic_scene().desk), render(&menu_scene().desk), render(&sweep_scene().desk));
    dump("windows", &windows);
    dump("menu", &menu);
    dump("sweep", &sweep);
    assert_eq!(fnv_masked(&windows, None), GOLDEN_WINDOWS);
    assert_eq!(fnv_masked(&sweep, None), GOLDEN_SWEEP);
    assert_eq!(fnv_masked(&menu, Some(MENU_MASK)), GOLDEN_MENU_MASKED);
    assert_eq!(classic_scene().desk.wm.focused(), Some(classic_scene().w2));
}

#[test]
fn classic_pointer_is_the_old_arrow() {
    let img = pointer_image(&Theme::classic());
    assert_eq!((img.width, img.height), (12, 16));
    // Row 9 of the pre-integration ARROW: "2111122222..".
    let row: String = img.pixels[9 * 12..10 * 12]
        .iter()
        .map(|p| match (p.a, p.r) {
            (0, _) => '.',
            (_, 255) => '1',
            _ => '2',
        })
        .collect();
    assert_eq!(row, "2111122222..");
}

fn preset_style(preset: &str) -> DesktopStyle {
    let raw = RawDesktopSettings { theme_preset: preset.into(), ..RawDesktopSettings::default() };
    prepare_style(&resolve(&validate(&raw).unwrap()), &StdFontSource).style
}

#[test]
fn dark_preset_frame_differs_only_in_role_colours() {
    let classic = Theme::classic();
    let dark_style = preset_style("dark");
    let dark = dark_style.theme.clone();
    let a = render(&classic_scene().desk);
    let b = render(&scene_with(dark_style).desk);
    assert_ne!(a.pixels, b.pixels);
    type Key = (u8, u8, u8, u8);
    let mut roles: BTreeMap<Key, BTreeSet<Key>> = BTreeMap::new();
    for &role in ColorRole::ALL {
        let (c, d) = (px(classic.rgba(role)), px(dark.rgba(role)));
        roles.entry((c.r, c.g, c.b, c.a)).or_default().insert((d.r, d.g, d.b, d.a));
    }
    for (i, (c, d)) in a.pixels.iter().zip(&b.pixels).enumerate() {
        let allowed = roles.get(&(c.r, c.g, c.b, c.a)).expect("classic pixel is a role colour");
        assert!(allowed.contains(&(d.r, d.g, d.b, d.a)), "pixel {i}: {c:?} -> {d:?}");
    }
}

#[test]
fn classic_opaque_path_uses_no_scratch_or_blends() {
    let (_, k) = render_counted(&menu_scene().desk);
    assert_eq!((k.scratch_allocs, k.blends, k.layered_bodies, k.shadow_builds), (0, 0, 0, 0));
    assert_eq!(k.direct_bodies, 3);

    let resolved = ResolvedDesktop { opacity_unfocused: 50, ..ResolvedDesktop::default() };
    let (_, k) = render_counted(&scene_with(prepare_style(&resolved, &StdFontSource).style).desk);
    assert_eq!((k.layered_bodies, k.direct_bodies, k.scratch_allocs), (2, 1, 1));
    assert!(k.blends > 0);
}

fn gui_window(desk: &mut WindowedDesktop, rect: Rectangle) -> WinId {
    let id = desk.alloc_term_window(Some(rect));
    let term = desk.terms.get_mut(&id).unwrap();
    term.gui_active = true;
    term.mouse_open = true;
    id
}

fn forwarded(action: &DesktopAction) -> Option<(WinId, i32)> {
    match action {
        DesktopAction::ForwardMouse { win_id, event, .. } => Some((*win_id, event.buttons)),
        _ => None,
    }
}

#[test]
fn capture_holds_the_recipient_across_borders_and_other_windows() {
    let (mut desk, shell) = WindowedDesktop::new(SCREEN);
    let gui = gui_window(&mut desk, Rectangle::from_coords(40, 40, 240, 200));
    let (a, _) = desk.handle_mouse(mouse(100, 100, 1));
    assert_eq!(forwarded(&a), Some((gui, 1)));
    assert_eq!(desk.capture, Some(gui));
    // Across the border, over another window and the bare desktop: still the captured sink.
    for (x, y) in [(41, 100), (300, 250), (2, 2)] {
        let (a, _) = desk.handle_mouse(mouse(x, y, 1));
        assert_eq!(forwarded(&a), Some((gui, 1)), "at {x},{y}");
    }
    let (a, _) = desk.handle_mouse(mouse(2, 2, 3));
    assert_eq!(forwarded(&a), Some((gui, 3)));
    let (a, _) = desk.handle_mouse(mouse(2, 2, 0));
    assert_eq!(forwarded(&a), Some((gui, 0)));
    assert_eq!(desk.capture, None);
    assert!(desk.menu.is_none());

    // B2 on an unfocused client goes to it without changing focus; B3 there never opens rio's menu.
    desk.alloc_term_window(Some(Rectangle::from_coords(250, 210, 470, 310)));
    let focused = desk.wm.focused();
    assert_ne!(focused, Some(gui));
    let (a, _) = desk.handle_mouse(mouse(100, 100, 2));
    assert_eq!(forwarded(&a), Some((gui, 2)));
    assert_eq!(desk.wm.focused(), focused);
    desk.handle_mouse(mouse(100, 100, 0));
    let (a, _) = desk.handle_mouse(mouse(100, 100, 4));
    assert_eq!(forwarded(&a), Some((gui, 4)));
    assert!(desk.menu.is_none());
    desk.handle_mouse(mouse(100, 100, 0));

    // Borders still belong to rio.
    let (a, _) = desk.handle_mouse(mouse(120, 41, 1));
    assert_eq!(a, DesktopAction::None);
    assert!(matches!(desk.drag, DragMode::Moving { id, .. } if id == gui));
    let _ = shell;
}

#[test]
fn wheel_reaches_exactly_one_target() {
    let (mut desk, shell) = WindowedDesktop::new(SCREEN);
    let text: String = (0..200).map(|n| format!("line {n}\n")).collect();
    desk.apply_shell_output(shell, &text);
    let gui = gui_window(&mut desk, Rectangle::from_coords(300, 200, 470, 310));
    desk.apply_shell_output(gui, &text);

    let (actions, _) = desk.handle_logical(
        &rio::pointer::LogicalSample { x: 350, y: 250, buttons: 0, wheel: Some(rio::pointer::Wheel::Up) },
        1,
    );
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        DesktopAction::ForwardMouse { win_id, event, then: Some(restore) } => {
            assert_eq!((*win_id, event.buttons, restore.buttons), (gui, 8, 0));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(desk.terms[&gui].scrollback, 0);
    assert_eq!(desk.terms[&shell].scrollback, 0);
    // The source's own restore record is redundant and dropped.
    let (actions, _) = desk.handle_logical(
        &rio::pointer::LogicalSample { x: 350, y: 250, buttons: 0, wheel: None },
        1,
    );
    assert!(actions.is_empty());

    // Over the console: one row older, nothing forwarded.
    let (a, dirty) = desk.handle_mouse(mouse(100, 100, 8));
    assert_eq!((a, dirty), (DesktopAction::None, true));
    assert_eq!(desk.terms[&shell].scrollback, 1);
    desk.handle_mouse(mouse(100, 100, 16));
    assert_eq!(desk.terms[&shell].scrollback, 0);

    // A modal menu consumes the wheel.
    desk.handle_mouse(mouse(5, 5, 4));
    assert_eq!(desk.handle_mouse(mouse(100, 100, 12)).0, DesktopAction::None);
    assert_eq!(desk.terms[&shell].scrollback, 0);
}

fn sample(x: i32, y: i32, buttons: i32) -> PointerSample {
    PointerSample { event: mouse(x, y, buttons), modifiers: Some(0), reset: None, seq: None }
}

#[test]
fn pending_chord_commits_at_its_deadline_without_input() {
    let mut resolved = ResolvedDesktop::default();
    resolved.input.bindings = vec![MouseBinding::parse("left+right=button2").unwrap()];
    let window = u64::from(resolved.input.chord_window_ms);
    let style = prepare_style(&resolved, &StdFontSource).style;
    let (mut desk, _) = WindowedDesktop::with_style(SCREEN, style);
    let gui = gui_window(&mut desk, Rectangle::from_coords(40, 40, 240, 200));
    let mut input = PointerInput::new(&desk.style.resolved.input);

    let fb = input.feed(&mut desk, &sample(100, 100, 1), 1000);
    assert!(fb.actions.is_empty(), "nothing leaks while the chord is pending");
    assert_eq!(input.next_deadline(), Some(1000 + window));
    assert!(input.tick(&mut desk, 1000 + window - 1).actions.is_empty());
    let fb = input.tick(&mut desk, 1000 + window);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 1)]);
    assert_eq!(input.next_deadline(), None);

    // Within the window the pair becomes logical button 2.
    input.feed(&mut desk, &sample(100, 100, 0), 1100);
    input.feed(&mut desk, &sample(100, 100, 1), 2000);
    let fb = input.feed(&mut desk, &sample(100, 100, 5), 2010);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 2)]);
}

#[test]
fn reset_sample_cancels_capture_with_a_final_zero() {
    let (mut desk, _) = WindowedDesktop::new(SCREEN);
    let gui = gui_window(&mut desk, Rectangle::from_coords(40, 40, 240, 200));
    let mut input = PointerInput::new(&desk.style.resolved.input);
    let fb = input.feed(&mut desk, &sample(100, 100, 1), 10);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 1)]);
    assert_eq!(desk.capture, Some(gui));

    let reset = PointerSample { event: mouse(100, 100, 0), modifiers: None, reset: Some(ResetCause::Device), seq: None };
    let fb = input.feed(&mut desk, &reset, 20);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 0)]);
    assert_eq!(desk.capture, None);
    assert!(!input.is_neutral(), "held buttons stay suppressed until released");
    assert!(input.feed(&mut desk, &sample(100, 100, 0), 25).actions.iter().all(|a| forwarded(a) != Some((gui, 1))));
    assert!(input.is_neutral());

    // Closing the captured client's mouse also cancels, and its final zero still reaches it.
    input.feed(&mut desk, &sample(100, 100, 1), 30);
    assert_eq!(desk.capture, Some(gui));
    desk.set_mouse_open(gui, false);
    assert_eq!(desk.capture, None);
    let fb = input.tick(&mut desk, 31);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 0)]);
    assert!(!desk.take_capture_lost());
}

// `input.scroll.wheel.enable = false` swapped in by activation: no detent from the
// mousex or the legacy source scrolls a console or reaches a client; back on, it does.
#[test]
fn wheel_enable_applies_live_to_mousex_and_legacy_samples() {
    let (mut desk, shell) = WindowedDesktop::new(SCREEN);
    let text: String = (0..200).map(|n| format!("line {n}\n")).collect();
    desk.apply_shell_output(shell, &text);
    let gui = gui_window(&mut desk, Rectangle::from_coords(300, 240, 470, 310));
    let mut renderer = renderer_for(&desk);
    let mut input = PointerInput::new(&desk.style.resolved.input);
    let mousex = |x, y, b, seq| PointerSample { event: mouse(x, y, b), modifiers: Some(0), reset: None, seq: Some(seq) };
    let legacy = |x, y, b| PointerSample { event: mouse(x, y, b), modifiers: None, reset: None, seq: None };
    let wheeled = |fb: &rio::desktop::Feedback| fb.actions.iter().filter_map(forwarded).any(|(_, b)| b & 24 != 0);

    input.feed(&mut desk, &mousex(100, 100, 8, 1), 10);
    input.feed(&mut desk, &mousex(100, 100, 0, 2), 11);
    assert_eq!(desk.terms[&shell].scrollback, 1);
    assert!(wheeled(&input.feed(&mut desk, &legacy(350, 270, 16), 12)));
    input.feed(&mut desk, &legacy(350, 270, 0), 13);

    let off = resolve(&validate(&RawDesktopSettings { scroll_wheel_enable: false, ..Default::default() }).unwrap());
    apply_activation(&mut desk, &mut renderer, &mut input, prepare_style(&off, &StdFontSource), false);
    assert!(!desk.style.resolved.input.wheel_enable);
    let mut at = 20;
    for (x, y) in [(100, 100), (350, 270)] {
        for (seq, b) in [(3, 8), (4, 0), (5, 16), (6, 0)] {
            at += 1;
            assert!(!wheeled(&input.feed(&mut desk, &mousex(x, y, b, seq), at)), "mousex {b} at {x},{y}");
            at += 1;
            assert!(!wheeled(&input.feed(&mut desk, &legacy(x, y, b), at)), "legacy {b} at {x},{y}");
        }
    }
    assert_eq!(desk.terms[&shell].scrollback, 1);
    assert_eq!(desk.terms[&gui].scrollback, 0);
    let fb = input.feed(&mut desk, &legacy(350, 270, 1 | 8), 40);
    assert_eq!(fb.actions.iter().filter_map(forwarded).collect::<Vec<_>>(), [(gui, 1)]);
    input.feed(&mut desk, &legacy(350, 270, 0), 41);

    apply_activation(&mut desk, &mut renderer, &mut input, prepare_style(&ResolvedDesktop::default(), &StdFontSource), false);
    input.feed(&mut desk, &legacy(100, 100, 8), 50);
    input.feed(&mut desk, &legacy(100, 100, 0), 51);
    assert_eq!(desk.terms[&shell].scrollback, 2);
}

struct BlockingAssets {
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl rio::wallpaper::AssetSource for BlockingAssets {
    fn read_bounded(&self, _path: &str, _limit: usize) -> io::Result<Vec<u8>> {
        let _ = self.entered.send(());
        let _ = self.release.lock().unwrap().recv();
        let mut ppm = b"P6 2 2 255\n".to_vec();
        ppm.extend([200, 10, 20].repeat(4));
        Ok(ppm)
    }
}

struct NoLoopIo;

impl rio::wallpaper::AssetSource for NoLoopIo {
    fn read_bounded(&self, path: &str, _limit: usize) -> io::Result<Vec<u8>> {
        panic!("event loop read asset {path}");
    }
}

#[test]
fn blocking_wallpaper_read_never_stalls_pointer_input() {
    use r9_desktop_config::{Fit, WallpaperSpec};
    use std::sync::{Mutex, mpsc};
    let resolved = ResolvedDesktop {
        wallpaper: Some(WallpaperSpec { path: "/lib/wall.ppm".into(), fit: Fit::Stretch }),
        ..ResolvedDesktop::default()
    };
    let PreparedStyle { style, font, .. } = prepare_style(&resolved, &StdFontSource);
    let (mut desk, _) = WindowedDesktop::with_style(SCREEN, style);
    let gui = gui_window(&mut desk, Rectangle::from_coords(40, 40, 240, 200));
    let mut renderer = SceneRenderer::new(NoLoopIo, font, &desk.style.theme);
    let mut input = PointerInput::new(&desk.style.resolved.input);

    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    let assets = BlockingAssets { entered: entered_tx, release: Mutex::new(release_rx) };
    let worker_resolved = resolved.clone();
    let worker = std::thread::spawn(move || {
        rio::desktop::prepare_style_with(&worker_resolved, &StdFontSource, &assets, Some((480, 320)))
    });
    entered.recv().unwrap();

    // The asset read is blocked; the loop keeps routing samples and painting frames.
    let desktop_px = px(desk.style.theme.rgba(ColorRole::Desktop));
    let mut forwarded_downs = 0;
    let mut frame = Image::new(1, 1);
    for n in 0..100u64 {
        let fb = input.feed(&mut desk, &sample(100, 100, (n % 2) as i32), n * 10);
        forwarded_downs += fb.actions.iter().filter_map(forwarded).filter(|&(w, b)| w == gui && b == 1).count();
        renderer.render(&mut frame, &desk);
        assert_eq!(frame.pixels[0], desktop_px);
    }
    assert_eq!(forwarded_downs, 50);

    release.send(()).unwrap();
    let prepared = worker.join().unwrap();
    apply_activation(&mut desk, &mut renderer, &mut input, prepared, true);
    renderer.render(&mut frame, &desk);
    assert_eq!(frame.pixels[0], Px::rgba(200, 10, 20, 255));
    let stats = renderer.wallpaper.stats();
    assert_eq!((stats.reads, stats.decodes), (1, 1));
    assert_eq!(renderer.perf().wallpaper_rescales, 0, "fitted off the loop for the current screen");
}

#[test]
fn modifier_warning_prints_once_across_reloads() {
    let mut resolved = ResolvedDesktop::default();
    resolved.input.bindings = vec![MouseBinding::parse("ctrl+right=button2").unwrap()];
    let (mut desk, _) = WindowedDesktop::with_style(SCREEN, prepare_style(&resolved, &StdFontSource).style);
    let mut renderer = renderer_for(&desk);
    let mut input = PointerInput::new(&desk.style.resolved.input);
    let bare = |b| PointerSample { event: mouse(5, 5, b), modifiers: None, reset: None, seq: None };
    let mut warnings = 0;
    for round in 0..3u64 {
        for (n, b) in [4, 0].into_iter().enumerate() {
            warnings += usize::from(input.feed(&mut desk, &bare(b), round * 100 + n as u64).modifier_warning);
        }
        desk.menu = None;
        apply_activation(&mut desk, &mut renderer, &mut input, prepare_style(&resolved, &StdFontSource), false);
    }
    assert_eq!(warnings, 1);
}

fn console(desk: &WindowedDesktop, id: WinId) -> (ConsoleLayout, usize) {
    let (layout, text) = desk.console_view(id).unwrap();
    let top = layout.visible(text.len(), 0).start;
    (layout, top)
}

fn cell(desk: &WindowedDesktop, id: WinId, row: usize, col: i32) -> (i32, i32) {
    let (layout, top) = console(desk, id);
    let at = layout.row_origin(row - top);
    (at.x + col * layout.cell_width + 1, at.y + 1)
}

fn shell_scene() -> (WindowedDesktop, WinId) {
    let (mut desk, id) = WindowedDesktop::new(SCREEN);
    desk.apply_shell_output(id, "hello world\nterm% ");
    for ch in "abc def".chars() {
        desk.handle_rune(ch);
    }
    (desk, id)
}

fn gesture(desk: &mut WindowedDesktop, from: (i32, i32), to: (i32, i32), chord: i32) -> Vec<DesktopAction> {
    let mut out = Vec::new();
    for (x, y, b) in [(from.0, from.1, 1), (to.0, to.1, 1), (to.0, to.1, chord), (to.0, to.1, 1), (to.0, to.1, 0)] {
        out.push(desk.handle_mouse(mouse(x, y, b)).0);
    }
    out
}

fn snarf(desk: &WindowedDesktop) -> String {
    String::from_utf8(desk.snarf.lock().unwrap().clone()).unwrap()
}

#[test]
fn cut_chord_removes_only_editable_text() {
    let (mut desk, id) = shell_scene();
    let (from, to) = (cell(&desk, id, 1, 10), cell(&desk, id, 1, 13));
    gesture(&mut desk, from, to, 3);
    assert_eq!(snarf(&desk), "def");
    assert_eq!(desk.terms[&id].editor.text(), "abc ");

    let (mut desk, id) = shell_scene();
    let (from, to) = (cell(&desk, id, 0, 0), cell(&desk, id, 0, 5));
    gesture(&mut desk, from, to, 3);
    assert_eq!(snarf(&desk), "hello");
    assert_eq!(desk.terms[&id].editor.text(), "abc def", "history is copy-only");
    assert!(desk.menu.is_none());
}

#[test]
fn paste_chord_inserts_snarf_and_submits_complete_lines() {
    let (mut desk, id) = shell_scene();
    *desk.snarf.lock().unwrap() = b"xyz".to_vec();
    let end = cell(&desk, id, 1, 13);
    gesture(&mut desk, end, end, 5);
    assert_eq!(desk.terms[&id].editor.text(), "abc defxyz");
    assert!(desk.menu.is_none());

    *desk.snarf.lock().unwrap() = b"ls\nda".to_vec();
    let end = cell(&desk, id, 1, 16);
    let actions = gesture(&mut desk, end, end, 5);
    assert!(actions.contains(&DesktopAction::SendInput { win_id: id, data: "abc defxyzls\n".into() }));
    assert_eq!(desk.terms[&id].editor.text(), "da");
}

#[test]
fn b2_on_a_console_opens_the_edit_menu_and_b3_the_window_menu() {
    let (mut desk, id) = shell_scene();
    let at = cell(&desk, id, 1, 2);
    desk.handle_mouse(mouse(at.0, at.1, 2));
    let labels: Vec<_> = desk.menu.as_ref().unwrap().items.iter().map(|i| i.label.clone()).collect();
    assert_eq!(labels, ["cut", "paste", "snarf", "plumb", "send"]);
    desk.handle_mouse(mouse(at.0, at.1, 0));
    desk.menu = None;
    desk.handle_mouse(mouse(at.0, at.1, 4));
    assert_eq!(desk.menu.as_ref().unwrap().items[5].label, "Reload");
}

fn b2_menu_pick(desk: &mut WindowedDesktop, at: (i32, i32), item: i32) -> DesktopAction {
    desk.handle_mouse(mouse(at.0, at.1, 2));
    let r = desk.menu.as_ref().unwrap().origin;
    let row = (r.x + 10, r.y + 2 + item * 22 + 8);
    desk.handle_mouse(mouse(row.0, row.1, 2));
    desk.handle_mouse(mouse(row.0, row.1, 0)).0
}

#[test]
fn b2_plumb_sends_the_clicked_word_or_the_selection() {
    let (mut desk, id) = shell_scene();
    let at = cell(&desk, id, 0, 8);
    for b in [1, 0] {
        desk.handle_mouse(mouse(at.0, at.1, b));
    }
    assert_eq!(
        b2_menu_pick(&mut desk, at, 3),
        DesktopAction::Plumb { win_id: id, data: "world".into(), click: Some(2) }
    );
    assert!(desk.menu.is_none());

    let (from, to) = (cell(&desk, id, 0, 0), cell(&desk, id, 0, 5));
    for (p, b) in [(from, 1), (to, 1), (to, 0)] {
        desk.handle_mouse(mouse(p.0, p.1, b));
    }
    assert_eq!(
        b2_menu_pick(&mut desk, to, 3),
        DesktopAction::Plumb { win_id: id, data: "hello".into(), click: None }
    );

    let (mut desk, id) = shell_scene();
    let at = cell(&desk, id, 1, 2);
    assert_eq!(
        b2_menu_pick(&mut desk, at, 3),
        DesktopAction::Plumb { win_id: id, data: "def".into(), click: Some(3) }
    );
    assert_eq!(desk.terms[&id].editor.text(), "abc def");
}

// ---- configuration selection and live swaps ----

const ROOT: &str = "/cfg/r9";

#[derive(Default)]
struct MemFs {
    files: RefCell<BTreeMap<String, Vec<u8>>>,
}

impl MemFs {
    fn put(&self, path: &str, bytes: &[u8]) {
        self.files.borrow_mut().insert(path.to_string(), bytes.to_vec());
    }

    fn current(&self, n: u32) {
        self.put(&format!("{ROOT}/current"), format!("gen-{n:04}\n").as_bytes());
    }

    fn generation(&self, n: u32, cfg: &[u8]) {
        let dir = format!("{ROOT}/generations/gen-{n:04}");
        self.put(&format!("{dir}/service.manifest"), b"# version=1\nUNIT id=rio kind=daemon\n");
        self.put(&format!("{dir}/svc/desktop.cfg"), cfg);
    }
}

impl ConfigFs for MemFs {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + '_>> {
        match self.files.borrow().get(path) {
            Some(bytes) => Ok(Box::new(io::Cursor::new(bytes.clone()))),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn exists(&self, path: &str) -> bool {
        let files = self.files.borrow();
        files.contains_key(path) || files.keys().any(|k| k.starts_with(&format!("{path}/")))
    }
}

fn cfg(preset: &str, border: i64) -> Vec<u8> {
    let raw = RawDesktopSettings {
        theme_preset: preset.into(),
        theme_border_width: border,
        ..RawDesktopSettings::default()
    };
    let launch = LaunchMeta {
        vdbar: true,
        workspaces: 2,
        autolaunch: vec!["acme".into()],
        startup_windows: vec![],
    };
    encode(&DesktopFile { launch, settings: validate(&raw).unwrap(), legacy: false }).unwrap()
}

fn hook(s: &Snapshot) -> PreparedStyle {
    prepare_style(&s.resolved, &StdFontSource)
}

struct Session {
    watcher: ConfigWatcher<PreparedStyle>,
    desk: WindowedDesktop,
    renderer: SceneRenderer<FsAssets>,
    input: PointerInput,
}

fn session(fs: &MemFs, selection: Selection) -> Session {
    let (mut watcher, prepared) = ConfigWatcher::start(fs, CfgRoot::new(ROOT), selection, 0, hook);
    let _ = watcher.take_diagnostics();
    let PreparedStyle { style, font, .. } = prepared;
    let (desk, _) = WindowedDesktop::with_style(SCREEN, style);
    let renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
    let input = PointerInput::new(&desk.style.resolved.input);
    Session { watcher, desk, renderer, input }
}

impl Session {
    fn cycle(&mut self, fs: &MemFs, now: u64) -> Option<OfferOutcome> {
        let request = self.watcher.poll(fs, now)?;
        let outcome = self.watcher.offer(request.prepare(fs, hook));
        if let Some(a) = self.watcher.try_activate(self.input.is_neutral(), self.desk.modal_active()) {
            apply_activation(&mut self.desk, &mut self.renderer, &mut self.input, a.assets, a.retry_assets);
        }
        Some(outcome)
    }

    fn border_pixel(&mut self) -> Px {
        let mut img = Image::new(1, 1);
        self.renderer.render(&mut img, &self.desk);
        let id = self.desk.wm.focused().unwrap();
        let r = self.desk.wm.window(id).unwrap().rect;
        img.pixels[(r.min.y as u32 * img.width + r.min.x as u32 + 20) as usize]
    }
}

#[test]
fn classic_when_no_configuration_exists() {
    let fs = MemFs::default();
    let s = session(&fs, Selection::FollowCurrent);
    assert_eq!(s.desk.style, DesktopStyle::classic());
    assert!(s.watcher.active().launch.is_none());
    assert_eq!(rio::desktop::launch_plan(s.watcher.active().launch.as_ref()), Default::default());
}

#[test]
fn generated_c_path_follows_current_and_swaps_style() {
    let fs = MemFs::default();
    fs.generation(1, &cfg("dark", 2));
    fs.current(1);
    let path = format!("{ROOT}/generations/gen-0001/svc/desktop.cfg");
    let selection = select(Some(&path), None, &fs, &CfgRoot::new(ROOT));
    assert_eq!(selection, Selection::FollowCurrent);
    let mut s = session(&fs, selection);
    assert_eq!(s.desk.style.theme.border_width, 2);
    assert_eq!(s.border_pixel(), px(Palette::preset(Preset::Dark).get(ColorRole::FocusBorder)));

    fs.generation(2, &cfg("light", 6));
    fs.current(2);
    assert_eq!(s.cycle(&fs, 1000), Some(OfferOutcome::Staged));
    assert_eq!(s.desk.style.theme.border_width, 6);
    assert_eq!(s.desk.wm.border_width(), 6);
    assert_eq!(s.border_pixel(), px(Palette::preset(Preset::Light).get(ColorRole::FocusBorder)));
}

#[test]
fn corrupt_reload_keeps_the_last_good_style() {
    let fs = MemFs::default();
    fs.generation(1, &cfg("dark", 3));
    fs.current(1);
    let mut s = session(&fs, Selection::FollowCurrent);
    let good = s.desk.style.clone();
    fs.generation(2, b"version=1\nnot a valid line\n");
    fs.current(2);
    assert!(matches!(s.cycle(&fs, 1000), Some(OfferOutcome::Rejected(_))));
    assert_eq!(s.desk.style, good);
    assert_eq!(s.watcher.take_diagnostics().len(), 1);
}

#[test]
fn rollback_reapplies_previous_settings() {
    let fs = MemFs::default();
    fs.generation(1, &cfg("dark", 1));
    fs.generation(2, &cfg("light", 5));
    fs.current(1);
    let mut s = session(&fs, Selection::FollowCurrent);
    let first = s.desk.style.clone();
    fs.current(2);
    s.cycle(&fs, 1000);
    assert_ne!(s.desk.style, first);
    fs.current(1);
    s.cycle(&fs, 2000);
    assert_eq!(s.desk.style, first);
}

#[test]
fn shells_survive_a_style_swap() {
    let mut sc = classic_scene();
    let desk = &mut sc.desk;
    *desk.snarf.lock().unwrap() = b"kept".to_vec();
    desk.terms.get_mut(&sc.w1).unwrap().scrollback = 500;
    let ids: Vec<WinId> = desk.terms.keys().copied().collect();
    let transcripts: Vec<String> =
        desk.terms.values().map(|t| t.transcript.lines().collect::<Vec<_>>().join("\n")).collect();
    let (focus, z) = (desk.wm.focused(), desk.wm.z_order().to_vec());
    let editor = desk.terms[&sc.w2].editor.clone();

    let mut renderer = renderer_for(desk);
    let mut input = PointerInput::new(&desk.style.resolved.input);
    let mut resolved = resolve(&validate(&RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 0,
        ..RawDesktopSettings::default()
    })
    .unwrap());
    resolved.input.bindings = vec![MouseBinding::parse("left+right=button2").unwrap()];
    apply_activation(desk, &mut renderer, &mut input, prepare_style(&resolved, &StdFontSource), false);

    assert_eq!(desk.terms.keys().copied().collect::<Vec<_>>(), ids);
    let after: Vec<String> =
        desk.terms.values().map(|t| t.transcript.lines().collect::<Vec<_>>().join("\n")).collect();
    assert_eq!(after, transcripts);
    assert_eq!((desk.wm.focused(), desk.wm.z_order().to_vec()), (focus, z));
    assert_eq!(desk.terms[&sc.w2].editor, editor);
    assert_eq!(snarf(desk), "kept");
    let (layout, text) = desk.console_view(sc.w1).unwrap();
    assert_eq!(desk.terms[&sc.w1].scrollback, layout.max_scroll(text.len()), "clamped after reflow");
    assert_eq!(desk.style.theme.border_width, 0);
    assert_eq!(input.next_deadline(), None);
    let _ = sc.w3;

    // Zero-width borders paint nothing and the body starts at the outer edge.
    let mut img = Image::new(1, 1);
    renderer.render(&mut img, desk);
    let r = desk.wm.window(sc.w2).unwrap().rect;
    assert_eq!(
        img.pixels[(r.min.y as u32 * img.width + r.min.x as u32 + 20) as usize],
        px(desk.style.theme.rgba(ColorRole::WindowBg))
    );
}

#[test]
fn startup_windows_config_decodes_to_launch_plan_and_apply_launch() {
    let startup_windows = vec![
        StartupWindow {
            command: "rc".into(),
            x: GeometryValue::Text("left+0".into()),
            y: GeometryValue::Text("top+0".into()),
            width: GeometryValue::Px(240),
            height: GeometryValue::Px(160),
            label: Some("term".into()),
            workspace: 0,
        },
        StartupWindow {
            command: "acme".into(),
            x: GeometryValue::Text("center".into()),
            y: GeometryValue::Text("middle".into()),
            width: GeometryValue::Text("50%".into()),
            height: GeometryValue::Text("full-20".into()),
            label: None,
            workspace: 2,
        },
    ];
    let file = DesktopFile {
        launch: LaunchMeta {
            vdbar: true,
            workspaces: 2,
            autolaunch: vec!["legacy".into()],
            startup_windows: startup_windows.clone(),
        },
        settings: validate(&RawDesktopSettings::default()).unwrap(),
        legacy: false,
    };
    let bytes = encode(&file).expect("encode startup windows");
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(text.contains("startupWindow=command=rc x=left+0 y=top+0 width=240 height=160 label=term workspace=0\n"));
    assert!(text.contains("startupWindow=command=acme x=center y=middle width=50%25 height=full-20 label= workspace=2\n"));
    let decoded = decode(&bytes).expect("decode startup windows");
    assert_eq!(decoded, file);
    assert_eq!(decoded.launch.startup_windows, startup_windows);
    let plan = rio::desktop::launch_plan(Some(&decoded.launch));
    assert_eq!(plan.startup_windows, startup_windows);
    let (mut desk, initial) =
        WindowedDesktop::for_launch(SCREEN, DesktopStyle::classic(), &plan);
    assert!(initial.is_none());
    assert!(desk.wm.windows().is_empty());
    let actions = desk.apply_launch(&plan);
    assert_eq!(desk.wm.windows().len(), 2);
    assert_eq!(actions.len(), 3);
    let ids: Vec<WinId> = desk.wm.windows().keys().copied().collect();
    assert_eq!(
        actions[0],
        DesktopAction::SpawnShell { win_id: ids[0], rect: Rectangle::from_coords(0, 0, 240, 160) }
    );
    assert_eq!(
        actions[1],
        DesktopAction::SpawnShell {
            win_id: ids[1],
            rect: Rectangle::from_coords(120, 10, 360, 310)
        }
    );
    assert_eq!(actions[2], DesktopAction::SendInput { win_id: ids[1], data: "acme\n".into() });
    assert_eq!(desk.wm.window(ids[0]).unwrap().label, "term");
    assert_eq!(desk.wm.window(ids[1]).unwrap().label, format!("rc {}", ids[1]));
    assert_eq!(desk.wm.window(ids[0]).unwrap().vdesk_id, 1);
    assert_eq!(desk.wm.window(ids[1]).unwrap().vdesk_id, 2);
}
