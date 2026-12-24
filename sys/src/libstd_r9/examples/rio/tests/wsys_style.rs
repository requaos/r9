//! The resolved style threaded through `WindowManager` geometry and the
//! stdio wsys compositor.

use r9_desktop_config::{ColorRole, Palette, Preset, ResolvedDesktop, Rgba, ScrollStep};
use r9_draw::color::Color;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::parse_mouse_packet;
use r9_gpui::theme::{Theme, bevel_highlight, bevel_shadow, to_draw_color};
use rio::WsysFs;
use rio::geometry::WindowGeometry;
use rio::gpui_compositor::GpuiCompositor;
use rio::window::{MIN_WIN_H, MIN_WIN_W, TITLEBAR_PX, WinId, WindowManager};
use rio::wsys::{CaptureTransport, Compositor};

fn manager() -> WindowManager {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    wm.alloc_window("acme", "-r 40 40 640 500");
    wm.alloc_window("chat", "-r 400 220 900 680");
    wm.alloc_window("tiny", "-r 1000 600 1010 610");
    wm.window_mut(2).unwrap().bind_gpu(7, 320, 200);
    wm
}

fn resolved(preset: Preset, border_width: u32) -> ResolvedDesktop {
    ResolvedDesktop { palette: Palette::preset(preset), border_width, ..Default::default() }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn rect_at(b: &[u8]) -> Rectangle {
    let i = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    Rectangle::from_coords(i(0), i(4), i(8), i(12))
}

/// Decode the `b`/`d`/`f`/`v` stream a compositor pass writes into (rect, fill colour).
fn fills(bytes: &[u8]) -> Vec<(Rectangle, Color)> {
    let mut tiles = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let msg = &bytes[at..];
        let u = |o: usize| u32::from_le_bytes(msg[o..o + 4].try_into().unwrap());
        at += match msg[0] {
            b'b' => {
                tiles.insert(u(1), Color(u(47)));
                51
            }
            b'd' => {
                out.push((rect_at(&msg[13..29]), tiles[&u(5)]));
                45
            }
            b'f' => 5,
            b'v' => 1,
            op => panic!("unexpected opcode {op}"),
        };
    }
    out
}

fn compose(compositor_theme: Option<Theme>, wm: &mut WindowManager) -> Vec<u8> {
    let cap = CaptureTransport::default();
    let mut c = match compositor_theme {
        Some(t) => Compositor::with_theme(cap.clone(), wm.screen(), t),
        None => Compositor::new(cap.clone(), wm.screen()),
    };
    c.compose(wm).unwrap();
    cap.written()
}

fn queued(wm: &WindowManager, id: WinId) -> usize {
    wm.window(id).unwrap().mouse.len()
}

#[test]
// Re-pinned for the 45-byte draw(3) `d` and Plan 9 chan codes (H3/H5).
fn unconfigured_compositor_output_is_byte_for_byte_unchanged() {
    let mut wm = manager();
    let bytes = compose(None, &mut wm);
    assert_eq!((bytes.len(), fnv(&bytes)), (808, 0xa9ec_5972_6aa5_05db));
}

#[test]
fn classic_style_keeps_geometry_and_unconfigured_output() {
    let mut wm = manager();
    let before: Vec<_> =
        wm.windows().values().map(|w| (w.rect, w.titlebar_rect(), w.content_rect())).collect();
    assert!(wm.apply_style(&ResolvedDesktop::default()).is_empty());
    let after: Vec<_> =
        wm.windows().values().map(|w| (w.rect, w.titlebar_rect(), w.content_rect())).collect();
    assert_eq!(before, after);
    let bytes = compose(None, &mut wm);
    assert_eq!((bytes.len(), fnv(&bytes)), (808, 0xa9ec_5972_6aa5_05db));
}

#[test]
fn a_configured_dark_theme_paints_every_role() {
    let mut wm = manager();
    let style = resolved(Preset::Dark, 3);
    wm.apply_style(&style);
    let t = Theme::from_resolved(&style);
    let drawn = fills(&compose(Some(t.clone()), &mut wm));
    let c = to_draw_color;
    assert_eq!(drawn[0], (wm.screen(), c(t.rgba(ColorRole::Desktop))));

    let mut expect = vec![(wm.screen(), c(t.rgba(ColorRole::Desktop)))];
    for id in wm.visible_windows() {
        let w = wm.window(id).unwrap();
        let g = WindowGeometry::new(w.rect, 3, true);
        for strip in g.border_strips() {
            expect.push((strip, c(t.border(w.current))));
        }
        expect.push((g.titlebar().unwrap(), c(t.rgba(ColorRole::TitleBg))));
        let body = if w.has_gpu() {
            t.rgba(ColorRole::GpuPlaceholder)
        } else {
            t.window_background(w.current)
        };
        expect.push((g.content(), c(body)));
    }
    assert_eq!(drawn, expect);
    assert!(drawn.iter().all(|(r, _)| !r.is_empty()));
    let classic = Theme::classic();
    assert_ne!(t.rgba(ColorRole::FocusBorder), classic.rgba(ColorRole::FocusBorder));
    assert!(drawn.iter().any(|f| f.1 == c(t.rgba(ColorRole::IdleBorder))));
    assert!(drawn.iter().any(|f| f.1 == c(t.rgba(ColorRole::FocusBorder))));
    assert!(drawn.iter().any(|f| f.1 == c(t.rgba(ColorRole::WindowBgUnfocused))));
}

#[test]
fn a_zero_border_paints_no_border_strips() {
    let mut wm = manager();
    let mut style = resolved(Preset::Dark, 0);
    style.palette.0[r9_desktop_config::ColorRole::FocusBorder as usize] = Rgba::rgb(1, 2, 3);
    style.palette.0[r9_desktop_config::ColorRole::IdleBorder as usize] = Rgba::rgb(4, 5, 6);
    wm.apply_style(&style);
    let t = Theme::from_resolved(&style);
    let drawn = fills(&compose(Some(t.clone()), &mut wm));
    assert!(
        drawn.iter().all(|f| f.1 != to_draw_color(t.rgba(ColorRole::FocusBorder))
            && f.1 != to_draw_color(t.rgba(ColorRole::IdleBorder)))
    );
    assert_eq!(drawn.len(), 1 + 2 * wm.visible_windows().len());
}

#[test]
fn border_width_drives_titlebar_content_and_the_published_gpu_rect() {
    for bw in [0_u32, 3, 16] {
        let mut wm = manager();
        wm.apply_style(&resolved(Preset::Plan9Classic, bw));
        assert_eq!(wm.border_width(), bw);
        let b = bw as i32;
        for w in wm.windows().values() {
            let r = w.rect;
            assert_eq!(
                w.titlebar_rect(),
                Rectangle::from_coords(
                    r.min.x + b,
                    r.min.y + b,
                    r.max.x - b,
                    r.min.y + b + TITLEBAR_PX
                ),
                "bw {bw}"
            );
            assert_eq!(
                w.content_rect(),
                Rectangle::from_coords(
                    r.min.x + b,
                    r.min.y + b + TITLEBAR_PX,
                    r.max.x - b,
                    r.max.y - b
                ),
                "bw {bw}"
            );
            assert_eq!(w.geometry(), WindowGeometry::new(r, bw, true));
        }
        let frame = GpuiCompositor::new(wm.screen()).build_frame(&wm);
        assert_eq!(frame.gpu_surfaces.len(), 1);
        assert_eq!(frame.gpu_surfaces[0].dest, wm.window(2).unwrap().content_rect(), "bw {bw}");
        let gpu = wm.window(2).unwrap().rect;
        assert_eq!(frame.gpu_surfaces[0].dest.min.x, gpu.min.x + b);
    }
}

#[test]
fn apply_style_emits_one_resize_per_changed_client_rect() {
    let mut wm = manager();
    let ids: Vec<WinId> = wm.windows().keys().copied().collect();
    assert!(ids.iter().all(|&id| queued(&wm, id) == 0));
    ids.iter().for_each(|&id| wm.window_mut(id).unwrap().open_mouse());

    let changed = wm.apply_style(&resolved(Preset::Dark, 8));
    assert_eq!(changed, ids);
    for &id in &ids {
        assert_eq!(queued(&wm, id), 1, "window {id}");
        let packet = wm.window_mut(id).unwrap().read_mouse(1, 49);
        let ev = parse_mouse_packet(&packet).unwrap();
        assert!(ev.resized);
        assert_eq!(ev.xy, wm.window(id).unwrap().content_rect().min);
    }

    assert!(wm.apply_style(&resolved(Preset::Light, 8)).is_empty());
    assert!(ids.iter().all(|&id| queued(&wm, id) == 0));
}

#[test]
fn apply_style_queues_nothing_for_native_delivery() {
    let mut wm = WindowManager::native(Rectangle::from_coords(0, 0, 1280, 800));
    let id = wm.alloc_window("rc", "-r 40 40 640 500");
    assert_eq!(wm.apply_style(&resolved(Preset::Dark, 12)), vec![id]);
    assert_eq!(queued(&wm, id), 0);
}

#[test]
fn apply_style_preserves_focus_z_order_ids_and_open_mice() {
    let mut wm = manager();
    wm.focus_and_raise(1);
    wm.lower(3);
    wm.window_mut(1).unwrap().open_mouse();
    let (focus, z, ids) =
        (wm.focused(), wm.z_order().to_vec(), wm.windows().keys().copied().collect::<Vec<_>>());
    let before: Vec<_> =
        wm.windows().values().map(|w| (w.rect, w.label.clone(), w.gpu_res_id)).collect();
    wm.apply_style(&resolved(Preset::Dark, 16));
    assert_eq!(wm.focused(), focus);
    assert_eq!(wm.z_order(), z.as_slice());
    assert_eq!(wm.windows().keys().copied().collect::<Vec<_>>(), ids);
    let after: Vec<_> =
        wm.windows().values().map(|w| (w.rect, w.label.clone(), w.gpu_res_id)).collect();
    assert_eq!(before, after);
    assert!(wm.window(1).unwrap().current);
    assert_eq!(wm.window(1).unwrap().mouse_opens, 1);
}

#[test]
fn minimum_sizes_follow_the_border_width() {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    assert_eq!(wm.min_size(), WindowGeometry::new(Rectangle::default(), 4, true).min_size());
    let id = wm.alloc_window("small", "-r 10 10 20 20");
    assert_eq!(wm.window(id).unwrap().rect.dy(), MIN_WIN_H);
    assert_eq!(wm.set_border_width(60), vec![id]);
    let (mw, mh) = WindowGeometry::new(Rectangle::default(), 60, true).min_size();
    assert!(mw > MIN_WIN_W && mh > MIN_WIN_H);
    assert_eq!(wm.min_size(), (mw, mh));
    let r = wm.window(id).unwrap().rect;
    assert!(r.dx() >= mw && r.dy() >= mh);
    wm.set_geometry(id, Rectangle::from_coords(10, 10, 11, 11));
    let r = wm.window(id).unwrap().rect;
    assert_eq!((r.dx(), r.dy()), (mw, mh));
}

#[test]
fn apply_style_updates_the_scroll_step() {
    let mut wm = manager();
    let mut style = ResolvedDesktop::default();
    style.input.lines_per_step = ScrollStep::Page;
    wm.apply_style(&style);
    assert_eq!(wm.scroll_step(), ScrollStep::Page);
    style.input.lines_per_step = ScrollStep::Lines(5);
    wm.apply_style(&style);
    assert_eq!(wm.scroll_step(), ScrollStep::Lines(5));
}

#[test]
fn a_styled_wsys_filesystem_starts_with_the_resolved_geometry() {
    let mut style = resolved(Preset::Dark, 9);
    style.input.lines_per_step = ScrollStep::Lines(3);
    let fs = WsysFs::with_style(800, 600, &style);
    assert_eq!(fs.wm.border_width(), 9);
    assert_eq!(fs.wm.scroll_step(), ScrollStep::Lines(3));
    let w = fs.wm.window(1).unwrap();
    assert_eq!(w.content_rect().min.x, w.rect.min.x + 9);
    assert_eq!(queued(&fs.wm, 1), 0);
}


#[test]
fn rounded_theme_clips_corners_and_emits_bevel_colours() {
    let mut wm = manager();
    let mut style = resolved(Preset::Dark, 4);
    style.window_corner_radius = 12;
    style.window_bevel = true;
    wm.apply_style(&style);
    let t = Theme::from_resolved(&style);
    let drawn = fills(&compose(Some(t.clone()), &mut wm));
    let desktop = to_draw_color(t.rgba(ColorRole::Desktop));
    let focused = wm.focused().unwrap();
    let rect = wm.window(focused).unwrap().rect;
    // The transparent rounded corner is not covered by any non-desktop fill.
    for (x, y) in [(rect.min.x, rect.min.y), (rect.max.x - 1, rect.min.y)] {
        assert!(
            !drawn.iter().any(|(r, c)| *c != desktop && r.contains(Point::new(x, y))),
            "corner {x},{y} must stay transparent"
        );
    }
    let base = t.border(true);
    assert!(drawn.iter().any(|(_, c)| *c == to_draw_color(bevel_highlight(base))));
    assert!(drawn.iter().any(|(_, c)| *c == to_draw_color(bevel_shadow(base))));
    // The body is still painted inside the rounded inner shape.
    let g = WindowGeometry::new(rect, 4, true).with_radius(12);
    let body = g.content();
    let (cx, cy) = (body.min.x + body.dx() / 2, body.min.y + body.dy() / 2);
    assert!(drawn.iter().any(|(r, c)| *c == to_draw_color(t.window_background(true)) && r.contains(Point::new(cx, cy))));
}
