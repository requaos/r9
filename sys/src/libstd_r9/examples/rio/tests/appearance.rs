//! Rounded geometry, bevels, menu layout, hit testing, shadows and live style
//! replacement across the software rio desktop.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    ColorRole, RawDesktopSettings, ResolvedDesktop, Rgba, resolve, validate,
};
use r9_draw::fontfile::StdFontSource;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{BUTTON_1, BUTTON_3, MouseEvent};
use r9_gpui::theme::{bevel_highlight, bevel_shadow};
use rio::desktop::{
    DesktopStyle, DragMode, FullScenePresenter, SceneRenderer, SoftSurface, SurfaceOp,
    WindowedDesktop,
    prepare_style,
};
use rio::effects::{px, shadow_extent_rounded};
use rio::geometry::{
    WindowGeometry, WindowHit, effective_radius, rect_inside_rounded, rounded_contains_pixel,
    rounded_row_span,
};
use rio::wallpaper::FsAssets;

fn screen() -> Rectangle {
    Rectangle::from_coords(0, 0, 640, 480)
}

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
}

fn style(raw: RawDesktopSettings) -> (DesktopStyle, rio::shellfont::ShellFont) {
    let resolved = resolve(&validate(&raw).unwrap());
    let prepared = prepare_style(&resolved, &StdFontSource);
    (prepared.style, prepared.font)
}

fn render(desk: &WindowedDesktop, font: rio::shellfont::ShellFont) -> Image {
    let mut renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
    let mut frame = Image::new(1, 1);
    renderer.render(&mut frame, desk);
    frame
}

fn rgb_at(frame: &Image, x: i32, y: i32) -> Px {
    frame.pixel(x as u32, y as u32)
}

#[test]
fn radius_zero_classic_pixels_are_unchanged() {
    let screen = screen();
    let (mut desk, id) = WindowedDesktop::new(screen);
    let rect = desk.wm.window(id).unwrap().rect;
    let classic = render(&desk, prepare_style(&ResolvedDesktop::default(), &StdFontSource).font);
    // Top-left pixel of the outer rect is the focused border colour in classic.
    assert_eq!(rgb_at(&classic, rect.min.x, rect.min.y), px(Rgba::rgb(0x55, 0xAA, 0xAA)));

    // An explicit all-zero appearance style renders byte-for-byte the same.
    let (s, font) = style(RawDesktopSettings {
        theme_border_width: 4,
        theme_window_corner_radius: 0,
        theme_window_bevel_enable: false,
        theme_menu_corner_radius: 0,
        theme_menu_item_corner_radius: 0,
        theme_menu_item_gap: 0,
        theme_menu_item_inset: 0,
        theme_menu_item_bevel_enable: false,
        theme_menu_item_bevel_thickness: 1,
        theme_scrollbar_track_corner_radius: 0,
        theme_scrollbar_thumb_corner_radius: 0,
        ..Default::default()
    });
    desk.set_style(s);
    let same = render(&desk, font);
    assert_eq!(classic.pixels, same.pixels);
}

#[test]
fn radius_clamping_and_inner_radius_derivation() {
    for (w, h) in [(1, 1), (4, 4), (9, 9), (20, 8), (8, 20), (200, 100)] {
        let r = Rectangle::from_coords(10, 20, 10 + w, 20 + h);
        assert_eq!(effective_radius(r, 256), w.min(h) / 2);
        assert_eq!(effective_radius(r, 0), 0);
        assert_eq!(effective_radius(r, 3), 3.min(w.min(h) / 2));
        // The row span and point predicate agree on every pixel.
        for y in r.min.y..r.max.y {
            let span = rounded_row_span(r, 256, y);
            for x in r.min.x..r.max.x {
                let inside = span.is_some_and(|(a, b)| x >= a && x < b);
                assert_eq!(inside, rounded_contains_pixel(r, 256, x, y), "{w}x{h} {x},{y}");
            }
        }
    }
    let outer = Rectangle::from_coords(0, 0, 200, 100);
    assert!(rect_inside_rounded(outer, 20, Rectangle::from_coords(20, 20, 180, 80)));
    assert!(!rect_inside_rounded(outer, 20, Rectangle::from_coords(0, 0, 10, 10)));
    let g = WindowGeometry::new(outer, 4, false).with_radius(20);
    assert_eq!(g.outer_radius(), 20);
    assert_eq!(g.inner_radius(), 16);
    let borderless = WindowGeometry::new(outer, 0, false).with_radius(20);
    assert_eq!(borderless.inner_radius(), 20);
    let tiny = WindowGeometry::new(Rectangle::from_coords(0, 0, 10, 10), 4, false).with_radius(256);
    assert_eq!(tiny.outer_radius(), 5);
    assert_eq!(tiny.inner_radius(), 1);
}

#[test]
fn window_rounding_bevel_and_borderless_clipping() {
    let screen = screen();
    let outer = Rectangle::from_coords(100, 100, 400, 300);
    let focus = "#FF2040";
    let idle = "#2040FF";
    let mut raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 4,
        theme_window_corner_radius: 12,
        theme_window_bevel_enable: true,
        ..Default::default()
    };
    raw.theme_colors.insert(ColorRole::FocusBorder, focus.into());
    raw.theme_colors.insert(ColorRole::IdleBorder, idle.into());
    let (s, font) = style(raw);
    let theme = s.theme.clone();
    let (mut desk, first) = WindowedDesktop::with_style(screen, s);
    desk.remove_window(first);
    let id = desk.alloc_term_window(Some(outer));
    let _unfocused = desk.alloc_term_window(Some(Rectangle::from_coords(420, 100, 620, 260)));
    desk.wm.focus_and_raise(id);
    let frame = render(&desk, font);

    let focus_rgba = Rgba::parse(focus).unwrap();
    let idle_rgba = Rgba::parse(idle).unwrap();
    let desktop = px(theme.rgba(ColorRole::Desktop));
    // Transparent outer corner is the desktop, not the border.
    assert_eq_px(rgb_at(&frame, outer.min.x, outer.min.y), desktop);
    assert_eq_px(rgb_at(&frame, outer.max.x - 1, outer.min.y), desktop);
    // Top/left bevel is highlight, bottom/right is shadow, following the arc.
    assert_eq_px(rgb_at(&frame, outer.min.x + 10, outer.min.y), px(bevel_highlight(focus_rgba)));
    assert_eq_px(rgb_at(&frame, outer.min.x, outer.min.y + 150), px(bevel_highlight(focus_rgba)));
    assert_eq_px(
        rgb_at(&frame, outer.max.x - 1, outer.max.y - 150),
        px(bevel_shadow(focus_rgba)),
    );
    assert_eq_px(
        rgb_at(&frame, outer.min.x + 150, outer.max.y - 1),
        px(bevel_shadow(focus_rgba)),
    );
    // The remaining border thickness is the base border colour.
    assert_eq_px(rgb_at(&frame, outer.min.x + 150, outer.min.y + 1), px(focus_rgba));
    assert_eq_px(rgb_at(&frame, outer.min.x + 1, outer.min.y + 150), px(focus_rgba));
    // An arc pixel on the outer rounded ring follows the radius and takes highlight.
    assert_eq_px(rgb_at(&frame, outer.min.x + 2, outer.min.y + 5), px(bevel_highlight(focus_rgba)));
    // The unfocused window derives its bevel from idleBorder independently.
    let idle_outer = desk.wm.window(_unfocused).unwrap().rect;
    assert_eq_px(
        rgb_at(&frame, idle_outer.min.x + 10, idle_outer.min.y),
        px(bevel_highlight(idle_rgba)),
    );
    assert_eq_px(
        rgb_at(&frame, idle_outer.min.x + 150, idle_outer.max.y - 1),
        px(bevel_shadow(idle_rgba)),
    );
    assert_eq_px(rgb_at(&frame, idle_outer.min.x + 150, idle_outer.min.y + 1), px(idle_rgba));

    // A borderless rounded window still clips its body to the rounded shape.
    let mut raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 0,
        theme_window_corner_radius: 16,
        ..Default::default()
    };
    raw.theme_colors.insert(ColorRole::WindowBg, "#112233".into());
    let (s, font) = style(raw);
    let bg = px(Rgba::rgb(0x11, 0x22, 0x33));
    let desk_color = px(s.theme.rgba(ColorRole::Desktop));
    let (mut desk, first) = WindowedDesktop::with_style(screen, s);
    desk.remove_window(first);
    desk.alloc_term_window(Some(outer));
    let frame = render(&desk, font);
    assert_eq_px(rgb_at(&frame, outer.min.x, outer.min.y), desk_color);
    assert_eq_px(rgb_at(&frame, outer.min.x + 4, outer.min.y + 4), desk_color);
    assert_eq_px(rgb_at(&frame, outer.min.x + 16, outer.min.y + 16), bg);
    assert_eq_px(rgb_at(&frame, outer.max.x - 1, outer.max.y - 1), desk_color);
}

fn assert_eq_px(got: Px, want: Px) {
    assert_eq!((got.r, got.g, got.b, got.a), (want.r, want.g, want.b, want.a));
}

#[test]
fn menu_layout_gaps_insets_pills_and_radii() {
    let mut raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_menu_corner_radius: 14,
        theme_menu_item_corner_radius: 11,
        theme_menu_item_gap: 4,
        theme_menu_item_inset: 5,
        theme_menu_item_bevel_enable: true,
        theme_menu_item_bevel_thickness: 2,
        ..Default::default()
    };
    raw.theme_colors.insert(ColorRole::MenuBg, "#101010".into());
    raw.theme_colors.insert(ColorRole::MenuItemBg, "#304050".into());
    raw.theme_colors.insert(ColorRole::MenuHover, "#6080A0".into());
    raw.theme_colors.insert(ColorRole::MenuBorder, "#FFAA00".into());
    let (s, font) = style(raw);
    let theme = s.theme.clone();
    let (mut desk, first) = WindowedDesktop::with_style(screen(), s);
    desk.remove_window(first);
    desk.handle_mouse(mouse(300, 200, BUTTON_3));
    let menu = desk.menu.as_ref().expect("menu open");
    let layout = menu.layout();
    assert_eq!(layout.outer_radius(), 14);
    assert_eq!(layout.item_radius(0), 11);
    let outer = layout.outer();
    assert_eq!(outer.dx(), 124);
    let count = menu.items.len() as i32;
    assert_eq!(outer.dy(), 2 + count * 22 + (count - 1) * 4 + 2);
    let item0 = layout.item_rect(0);
    let item1 = layout.item_rect(1);
    assert_eq!(item0.min.x, outer.min.x + 2 + 5);
    assert_eq!(item0.max.x, outer.max.x - 2 - 5);
    assert_eq!(item1.min.y, item0.max.y + 4);
    // Gap rows and transparent pill corners do not hover.
    assert_eq!(layout.hit(Point::new(item0.min.x + 20, item0.max.y + 1)), None);
    assert_eq!(layout.hit(Point::new(item0.min.x, item0.min.y)), None);
    assert_eq!(layout.hit(Point::new(item0.min.x + 20, item0.min.y + 11)), Some(0));

    // Pointer motion in the gap leaves hovered unset; on the pill it hovers.
    desk.handle_mouse(mouse(item0.min.x + 20, item0.max.y + 1, 0));
    assert_eq!(desk.menu.as_ref().unwrap().hovered, None);
    desk.handle_mouse(mouse(item0.min.x + 20, item0.min.y + 11, 0));
    assert_eq!(desk.menu.as_ref().unwrap().hovered, Some(0));
    // A click in the gap activates nothing.
    let (action, _) = desk.handle_mouse(mouse(item0.min.x + 20, item0.max.y + 1, BUTTON_1));
    assert_eq!(action, rio::desktop::DesktopAction::None);
    assert_eq!(desk.drag, DragMode::None);

    // Rendering: outer menu radius clips the border, item faces and bevels use
    // the normal/hover faces independently.
    desk.handle_mouse(mouse(300, 200, BUTTON_3));
    desk.menu.as_mut().unwrap().hovered = Some(1);
    let frame = render(&desk, font);
    let menu = desk.menu.as_ref().unwrap();
    let layout = menu.layout();
    let outer = layout.outer();
    let item0 = layout.item_rect(0);
    let item1 = layout.item_rect(1);
    assert_eq_px(rgb_at(&frame, outer.min.x, outer.min.y), px(theme.rgba(ColorRole::Desktop)));
    assert_eq_px(rgb_at(&frame, outer.min.x + 60, outer.min.y), px(Rgba::parse("#FFAA00").unwrap()));
    let face0 = Rgba::parse("#304050").unwrap();
    let face1 = Rgba::parse("#6080A0").unwrap();
    // Normal item: face centre and its own bevel.
    assert_eq_px(rgb_at(&frame, item0.min.x + 40, item0.min.y + 11), px(face0));
    assert_eq_px(rgb_at(&frame, item0.min.x + 40, item0.min.y), px(bevel_highlight(face0)));
    assert_eq_px(rgb_at(&frame, item0.min.x + 40, item0.max.y - 1), px(bevel_shadow(face0)));
    // Hovered item: hover face and a bevel derived from it.
    assert_eq_px(rgb_at(&frame, item1.min.x + 80, item1.min.y + 11), px(face1));
    assert_eq_px(rgb_at(&frame, item1.min.x + 80, item1.min.y), px(bevel_highlight(face1)));
    assert_eq_px(rgb_at(&frame, item1.min.x + 80, item1.max.y - 1), px(bevel_shadow(face1)));
    // Gap between items shows the menu background.
    assert_eq_px(
        rgb_at(&frame, outer.min.x + 40, item0.max.y + 1),
        px(theme.rgba(ColorRole::MenuBg)),
    );
}

#[test]
fn item_bevel_thickness_one_and_eight_and_independent_radii() {
    for (thickness, radius) in [(1, 0), (8, 0), (2, 11)] {
        let mut raw = RawDesktopSettings {
            theme_preset: "dark".into(),
            theme_menu_corner_radius: 0,
            theme_menu_item_corner_radius: radius,
            theme_menu_item_bevel_enable: true,
            theme_menu_item_bevel_thickness: thickness,
            ..Default::default()
        };
        raw.theme_colors.insert(ColorRole::MenuBg, "#101010".into());
        raw.theme_colors.insert(ColorRole::MenuItemBg, "#405060".into());
        raw.theme_colors.insert(ColorRole::MenuBorder, "#00FF00".into());
        let (s, font) = style(raw);
        let theme = s.theme.clone();
        let (mut desk, first) = WindowedDesktop::with_style(screen(), s);
        desk.remove_window(first);
        desk.handle_mouse(mouse(100, 100, BUTTON_3));
        let frame = render(&desk, font);
        let layout = desk.menu.as_ref().unwrap().layout();
        let item = layout.item_rect(0);
        let face = Rgba::parse("#405060").unwrap();
        let x = item.min.x + 40;
        let t = thickness as i32;
        let hi = px(bevel_highlight(face));
        let sh = px(bevel_shadow(face));
        if radius == 0 {
            assert_eq_px(rgb_at(&frame, x, item.min.y), hi);
            assert_eq_px(rgb_at(&frame, x, item.min.y + t - 1), hi);
            assert_eq_px(rgb_at(&frame, x, item.min.y + t), px(face));
            assert_eq_px(rgb_at(&frame, x, item.max.y - t - 1), px(face));
            assert_eq_px(rgb_at(&frame, x, item.max.y - t), sh);
            assert_eq_px(rgb_at(&frame, x, item.max.y - 1), sh);
        } else {
            // Pill items still clamp their radius and keep the bevel.
            assert_eq!(effective_radius(item, radius as u32), 11);
            assert_eq_px(rgb_at(&frame, x, item.min.y), hi);
            assert_eq_px(rgb_at(&frame, x, item.min.y + 11), px(face));
            assert_eq_px(rgb_at(&frame, x, item.max.y - 1), sh);
        }
        // Square outer menu corners still paint the menu border.
        assert_eq_px(
            rgb_at(&frame, layout.outer().min.x, layout.outer().min.y),
            px(theme.rgba(ColorRole::MenuBorder)),
        );
        // A rounded outer menu with square items is independent.
        if radius == 0 {
            let mut raw2 = RawDesktopSettings {
                theme_preset: "dark".into(),
                theme_menu_corner_radius: 14,
                theme_menu_item_corner_radius: 0,
                ..Default::default()
            };
            raw2.theme_colors.insert(ColorRole::MenuBg, "#101010".into());
            let (s2, _) = style(raw2);
            let (mut d2, first2) = WindowedDesktop::with_style(screen(), s2);
            d2.remove_window(first2);
            d2.handle_mouse(mouse(100, 100, BUTTON_3));
            let l2 = d2.menu.as_ref().unwrap().layout();
            assert_eq!(l2.outer_radius(), 14);
            assert_eq!(l2.item_radius(0), 0);
            let item = l2.item_rect(0);
            assert!(l2.hit(Point::new(item.min.x + 5, item.min.y + 11)).is_some());
            assert!(l2.hit(l2.outer().min).is_none());
        }
    }
}

#[test]
fn rounded_windows_do_not_receive_input_in_transparent_corners() {
    let outer = Rectangle::from_coords(100, 100, 400, 300);
    let g = WindowGeometry::new(outer, 4, false).with_radius(20);
    assert_eq!(g.hit(Point::new(outer.min.x, outer.min.y)), WindowHit::Outside);
    assert_eq!(g.hit(Point::new(outer.min.x + 1, outer.min.y + 1)), WindowHit::Outside);
    assert_eq!(g.hit(Point::new(outer.min.x + 5, outer.min.y + 5)), WindowHit::Outside);
    assert_eq!(
        g.hit(Point::new(outer.min.x + 8, outer.min.y + 8)),
        WindowHit::Corner(rio::desktop::ResizeCorner::NW)
    );
    assert_eq!(g.hit(Point::new(outer.min.x + 150, outer.min.y + 150)), WindowHit::Content);
    assert_eq!(g.hit(Point::new(outer.min.x + 20, outer.min.y + 20)), WindowHit::Content);

    let (s, _) = style(RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_window_corner_radius: 20,
        ..Default::default()
    });
    let (mut desk, first) = WindowedDesktop::with_style(screen(), s);
    desk.remove_window(first);
    let top = desk.alloc_term_window(Some(outer));
    let below = desk.alloc_term_window(Some(Rectangle::from_coords(80, 80, 500, 400)));
    desk.wm.focus_and_raise(top);
    assert_eq!(desk.wm.focused(), Some(top));
    assert_eq!(desk.wm.hit_test(Point::new(outer.min.x, outer.min.y)), Some(below));
    assert_eq!(desk.wm.hit_test(Point::new(outer.min.x + 150, outer.min.y + 150)), Some(top));
    // Clicking the transparent corner focuses the window below, not the top one.
    desk.handle_mouse(mouse(outer.min.x, outer.min.y, BUTTON_1));
    assert_eq!(desk.wm.focused(), Some(below));
    desk.handle_mouse(mouse(outer.min.x, outer.min.y, 0));
}

#[test]
fn rounded_scrollbars_preserve_geometry_and_wheel_behaviour() {
    let screen = screen();
    let lines = (1..=80).map(|i| format!("line {i}\n")).collect::<String>();
    let make = |thumb_radius: i64| {
        let mut raw = RawDesktopSettings {
            theme_preset: "dark".into(),
            theme_scrollbar_track_corner_radius: 6,
            theme_scrollbar_thumb_corner_radius: thumb_radius,
            ..Default::default()
        };
        raw.theme_colors.insert(ColorRole::ScrollBg, "#203040".into());
        raw.theme_colors.insert(ColorRole::ScrollThumb, "#A0B0C0".into());
        let (s, font) = style(raw);
        let (mut desk, id) = WindowedDesktop::with_style(screen, s);
        desk.apply_shell_output(id, &lines);
        (desk, id, font)
    };
    let (mut classic, id0, _) = make(0);
    let (mut rounded, id1, font) = make(8);
    let g0 = classic.geometry(id0).unwrap();
    let g1 = rounded.geometry(id1).unwrap();
    let (layout0, text0) = classic.console_view(id0).unwrap();
    let (layout1, text1) = rounded.console_view(id1).unwrap();
    let thumb0 = layout0.thumb(g0.scroll(), text0.len(), classic.terms[&id0].scrollback);
    let thumb1 = layout1.thumb(g1.scroll(), text1.len(), rounded.terms[&id1].scrollback);
    assert_eq!(thumb0, thumb1);
    // The rounded thumb clips its corner to the track colour; the centre is thumb.
    let frame = render(&rounded, font);
    let thumb = thumb1.unwrap();
    let track = Rgba::parse("#203040").unwrap();
    let thumb_color = Rgba::parse("#A0B0C0").unwrap();
    assert_eq_px(rgb_at(&frame, thumb.min.x, thumb.min.y), px(track));
    assert_eq_px(rgb_at(&frame, thumb.min.x + thumb.dx() / 2, thumb.min.y + thumb.dy() / 2), px(thumb_color));
    // The track itself is rounded too.
    let sb = g1.scroll();
    assert_eq_px(
        rgb_at(&frame, sb.min.x, sb.min.y),
        px(rounded.style.theme.rgba(ColorRole::WindowBg)),
    );
    let track_y = if thumb.min.y > sb.min.y + 10 { sb.min.y + 10 } else { sb.max.y - 10 };
    assert_eq_px(rgb_at(&frame, sb.min.x + 4, track_y), px(track));
    // Wheel scrolling is identical with and without rounded scrollbars.
    for buttons in [8, 16, 8] {
        classic.handle_mouse(mouse(200, 200, buttons));
        rounded.handle_mouse(mouse(200, 200, buttons));
        classic.handle_mouse(mouse(200, 200, 0));
        rounded.handle_mouse(mouse(200, 200, 0));
    }
    assert_eq!(
        classic.terms[&id0].scrollback,
        rounded.terms[&id1].scrollback
    );
}

#[test]
fn rounded_drop_shadows_follow_the_shape() {
    let outer = Rectangle::from_coords(100, 100, 300, 220);
    let mut raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 4,
        theme_window_corner_radius: 20,
        shadow_enable: true,
        shadow_offset_x: 0,
        shadow_offset_y: 0,
        shadow_radius: 6,
        shadow_spread: 2,
        shadow_opacity: 100,
        ..Default::default()
    };
    raw.theme_colors.insert(ColorRole::FocusBorder, "#FF0000".into());
    let (s, font) = style(raw);
    let spec = s.resolved.shadow.clone().expect("shadow enabled");
    assert!(shadow_extent_rounded(outer, &spec, 20).is_some());
    let (mut desk, first) = WindowedDesktop::with_style(screen(), s);
    desk.remove_window(first);
    desk.alloc_term_window(Some(outer));
    let frame = render(&desk, font);
    let desktop = px(desk.style.theme.rgba(ColorRole::Desktop));
    // Inside the rounded window's transparent corner the rounded shadow is
    // visible (darker than the desktop), not the border and not the plain desktop.
    let corner = rgb_at(&frame, outer.min.x + 2, outer.min.y + 2);
    assert_ne_px(corner, px(Rgba::parse("#FF0000").unwrap()));
    assert!(corner.r < desktop.r && corner.g < desktop.g && corner.b < desktop.b, "{corner:?}");
    // Far outside the shadow extent is plain desktop.
    assert_eq_px(rgb_at(&frame, 20, 20), desktop);
}

fn assert_ne_px(a: Px, b: Px) {
    assert_ne!((a.r, a.g, a.b, a.a), (b.r, b.g, b.b, b.a));
}

#[test]
fn live_style_switch_and_rollback_preserve_session_and_restore_pixels() {
    let screen = screen();
    let (mut desk, first) = WindowedDesktop::new(screen);
    let second = desk.alloc_term_window(Some(Rectangle::from_coords(320, 180, 600, 420)));
    desk.wm.focus_and_raise(first);
    let classic_font = prepare_style(&ResolvedDesktop::default(), &StdFontSource).font;
    let classic_frame = render(&desk, classic_font);
    let ids: Vec<_> = desk.wm.visible_windows();
    let z = desk.wm.z_order().to_vec();
    let focus = desk.wm.focused();

    let modern_raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_border_width: 2,
        theme_window_corner_radius: 12,
        theme_menu_corner_radius: 12,
        theme_scrollbar_track_corner_radius: 5,
        theme_scrollbar_thumb_corner_radius: 5,
        ..Default::default()
    };
    let (modern, modern_font) = style(modern_raw);
    let modern_theme = modern.theme.clone();
    desk.set_style(modern);
    assert_eq!(desk.wm.visible_windows(), ids);
    assert_eq!(desk.wm.z_order(), z.as_slice());
    assert_eq!(desk.wm.focused(), focus);
    let modern_frame = render(&desk, modern_font);
    let rect = desk.wm.window(first).unwrap().rect;
    assert_eq_px(
        rgb_at(&modern_frame, rect.min.x, rect.min.y),
        px(modern_theme.rgba(ColorRole::Desktop)),
    );

    let (classic, classic_font) = style(RawDesktopSettings::default());
    desk.set_style(classic);
    assert_eq!(desk.wm.visible_windows(), ids);
    assert_eq!(desk.wm.z_order(), z.as_slice());
    assert_eq!(desk.wm.focused(), focus);
    let back = render(&desk, classic_font);
    assert_eq!(classic_frame.pixels, back.pixels);
    assert_eq!(desk.wm.windows().len(), 2);
    let _ = second;
}

#[test]
fn presenter_damage_reaches_old_and_new_rounded_extents_on_style_switch() {
    let screen = screen();
    let (mut desk, id) = WindowedDesktop::new(screen);
    let rect = desk.wm.window(id).unwrap().rect;
    let classic_prep = prepare_style(&ResolvedDesktop::default(), &StdFontSource);
    let mut renderer = SceneRenderer::new(FsAssets, classic_prep.font, &desk.style.theme);
    let mut surface = SoftSurface::new(screen);
    let mut presenter = FullScenePresenter::new(rio::desktop::GuiMode::Composite);
    let far = Point::new(630, 470);
    presenter.present(&mut surface, &mut renderer, &desk, far).unwrap();
    assert!(surface.log.iter().any(|op| matches!(op, SurfaceOp::Upload { rect, .. } if *rect == screen)));

    let modern_raw = RawDesktopSettings {
        theme_preset: "dark".into(),
        theme_window_corner_radius: 16,
        ..Default::default()
    };
    let (modern, modern_font) = style(modern_raw);
    desk.set_style(modern);
    renderer.set_font(modern_font);
    surface.log.clear();
    presenter.present(&mut surface, &mut renderer, &desk, far).unwrap();
    let full = surface.log.iter().any(|op| matches!(op, SurfaceOp::Upload { rect, .. } if *rect == screen));
    assert!(full, "a style change repaints the whole screen including old and new extents");
    assert_eq!(desk.wm.window(id).unwrap().rect, rect);
}
