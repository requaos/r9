//! Configured GPUI compositor: theme roles, border widths, capability-gated
//! shadows, wallpaper and opacity.

use std::rc::Rc;

use r9_desktop_config::{ColorRole, Palette, Preset, ResolvedDesktop, Rgba, ShadowSpec};
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasTile};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::scene::{Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::theme::{Theme, bevel_highlight, bevel_shadow, to_draw_color};
use r9_gpui::{
    PresentedFrame, Presentation, PresenterError, ScenePresenter, SoftwareScenePresenter,
    SoftwareSurface,
};
use rio::effects::{scale_alpha, shadow_extent};
use rio::geometry::WindowGeometry;
use rio::gpui_compositor::{GpuiCompositor, GpuiDiagnostic, GpuiFrame, GpuiStyle};
use rio::window::{DESKTOP_COLOR, WindowManager};

const CAPS_ALL: PresenterCapabilities = PresenterCapabilities::ALL;
const CAPS_NONE: PresenterCapabilities = PresenterCapabilities::NONE;

fn manager() -> WindowManager {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    wm.alloc_window("acme", "-r 40 40 640 500");
    wm.alloc_window("chat-rs", "-r 400 220 900 680");
    wm
}

fn theme(preset: Preset, width: u32) -> Theme {
    let mut resolved = ResolvedDesktop::default();
    resolved.palette = Palette::preset(preset);
    resolved.border_width = width;
    Theme::from_resolved(&resolved)
}

fn style(theme: &Theme) -> GpuiStyle {
    GpuiStyle::new(theme.clone())
}

fn quads(frame: &GpuiFrame) -> Vec<&Quad> {
    frame
        .scene
        .primitives()
        .iter()
        .filter_map(|p| if let ScenePrimitive::Quad(q) = p { Some(q) } else { None })
        .collect()
}

fn quad_at(frame: &GpuiFrame, bounds: Rectangle) -> Option<&Quad> {
    quads(frame).into_iter().rev().find(|q| q.bounds == bounds)
}

fn c(rgba: Rgba) -> Color {
    to_draw_color(rgba)
}

fn shadow_spec() -> ShadowSpec {
    ShadowSpec {
        offset_x: 6,
        offset_y: -4,
        radius: 10,
        spread: 2,
        color: Rgba { a: 0x80, ..Rgba::rgb(0, 0, 0) },
    }
}

#[test]
fn dark_and_light_themes_color_every_role() {
    for preset in [Preset::Dark, Preset::Light] {
        let wm = manager();
        let t = theme(preset, 4);
        let comp = GpuiCompositor::with_style(wm.screen(), style(&t), CAPS_NONE);
        let frame = comp.build_frame(&wm);
        let focused = wm.focused().unwrap();
        assert_eq!(
            quad_at(&frame, wm.screen()).unwrap().background,
            c(t.rgba(ColorRole::Desktop))
        );
        assert_ne!(
            c(t.rgba(ColorRole::Desktop)),
            Color(DESKTOP_COLOR),
            "{preset:?} must differ from classic"
        );

        for id in wm.visible_windows() {
            let win = wm.window(id).unwrap();
            let f = id == focused;
            let g = WindowGeometry::new(win.rect, 4, true);
            for strip in g.border_strips() {
                let q = quad_at(&frame, strip).unwrap();
                assert_eq!(q.background, c(t.border(f)));
            }
            let title = g.titlebar().unwrap();
            assert_eq!(
                quad_at(&frame, title).unwrap().background,
                c(t.rgba(ColorRole::TitleBg))
            );
            assert_eq!(quad_at(&frame, g.content()).unwrap().background, c(t.window_background(f)));
            let label = Rectangle::from_coords(
                title.min.x + 8,
                title.min.y + 8,
                title.max.x - 8,
                title.min.y + 12,
            );
            assert_eq!(quad_at(&frame, label).unwrap().background, c(t.title_label(f)));
        }

        let bar = quad_at(&frame, comp.vdbar_rect()).unwrap();
        assert_eq!(bar.background, c(t.rgba(ColorRole::VdbarBg)));
        let colors: Vec<Color> = quads(&frame).iter().map(|q| q.background).collect();
        for role in [ColorRole::VdbarActive, ColorRole::VdbarText, ColorRole::VdbarBadge] {
            assert!(
                colors.contains(&c(t.rgba(role))),
                "{preset:?} vdbar role {}",
                role.key()
            );
        }
        assert!(frame.diagnostics.is_empty(), "{:?}", frame.diagnostics);
    }
}

#[test]
fn border_widths_zero_three_and_sixteen() {
    for width in [0u32, 3, 16] {
        let wm = manager();
        let t = theme(Preset::Dark, width);
        let frame = GpuiCompositor::with_style(wm.screen(), style(&t), CAPS_NONE).build_frame(&wm);
        let focused = wm.focused().unwrap();
        let win = wm.window(focused).unwrap();
        let g = WindowGeometry::new(win.rect, width, true);
        let border_quads: Vec<&Quad> = quads(&frame)
            .into_iter()
            .filter(|q| win.rect.contains_rect(q.bounds) && !g.inner().contains_rect(q.bounds))
            .collect();
        if width == 0 {
            assert!(border_quads.is_empty(), "width 0 paints no border");
        } else {
            assert_eq!(border_quads.len(), 4);
            assert!(border_quads.iter().all(|q| q.background == c(t.rgba(ColorRole::FocusBorder))));
            let top = g.border_strips()[0];
            assert_eq!(top.dy(), width as i32);
            assert!(border_quads.iter().any(|q| q.bounds == top));
            let left = g.border_strips()[2];
            assert_eq!(left.dx(), width as i32);
        }
        assert!(quads(&frame).iter().all(|q| q.border_widths == [0.0; 4]));
        assert!(quad_at(&frame, g.content()).is_some());
        assert_eq!(g.content().min.x - win.rect.min.x, width as i32);
    }
}

#[test]
fn shadow_primitive_precedes_its_window_with_a_padded_clip() {
    let wm = manager();
    let spec = shadow_spec();
    let comp = GpuiCompositor::with_style(
        wm.screen(),
        style(&theme(Preset::Dark, 3)).with_shadow(Some(spec.clone())),
        CAPS_ALL,
    );
    let frame = comp.build_frame(&wm);
    let prims = frame.scene.primitives();
    let shadows: Vec<(usize, &r9_gpui::scene::Shadow)> = prims
        .iter()
        .enumerate()
        .filter_map(|(i, p)| if let ScenePrimitive::Shadow(s) = p { Some((i, s)) } else { None })
        .collect();
    assert_eq!(shadows.len(), 2);
    for id in wm.visible_windows() {
        let rect = wm.window(id).unwrap().rect;
        let expect_bounds = Rectangle::from_coords(
            rect.min.x - 2 + 6,
            rect.min.y - 2 - 4,
            rect.max.x + 2 + 6,
            rect.max.y + 2 - 4,
        );
        let (index, s) = shadows.iter().find(|(_, s)| s.bounds == expect_bounds).unwrap();
        assert_eq!(s.clip, shadow_extent(rect, &spec).unwrap());
        assert!(s.clip.contains_rect(s.bounds));
        assert_eq!(s.blur_radius, 10.0);
        assert_eq!(s.color, c(spec.color));
        let next = &prims[index + 1];
        assert!(matches!(next, ScenePrimitive::Quad(q) if rect.contains_rect(q.bounds)));
    }
    assert!(frame.diagnostics.is_empty());
}

#[test]
fn unsupported_backend_drops_effects_and_diagnoses() {
    let wm = manager();
    let comp = GpuiCompositor::with_style(
        wm.screen(),
        style(&theme(Preset::Dark, 4))
            .with_shadow(Some(shadow_spec()))
            .with_opacity(80, 60)
            .with_wallpaper(true),
        CAPS_NONE,
    );
    let frame = comp.build_frame(&wm);
    assert!(
        !frame
            .scene
            .primitives()
            .iter()
            .any(|p| matches!(p, ScenePrimitive::Shadow(_) | ScenePrimitive::PolychromeSprite(_)))
    );
    assert!(!frame.alpha_capable);
    assert!(quads(&frame).iter().all(|q| q.background.0 & 0xFF == 0xFF));
    for d in [
        GpuiDiagnostic::ShadowUnsupported,
        GpuiDiagnostic::OpacityUnsupported,
        GpuiDiagnostic::WallpaperUnsupported,
    ] {
        assert!(frame.diagnostics.contains(&d), "{d:?} in {:?}", frame.diagnostics);
    }
    assert_eq!(frame.diagnostics.len(), 3, "one diagnostic per limitation");
}

#[test]
fn compose_intersects_with_the_presenter_capabilities() {
    #[derive(Default)]
    struct Sink;
    impl SoftwareSurface for Sink {
        fn fill_rect(&self, _: Rectangle, _: Color) -> std::io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut wm = manager();
    let comp = GpuiCompositor::with_style(
        wm.screen(),
        style(&theme(Preset::Light, 4)).with_shadow(Some(shadow_spec())).with_opacity(50, 50),
        CAPS_ALL,
    );
    assert_eq!(comp.capabilities(), CAPS_ALL);
    let mut presenter =
        SoftwareScenePresenter::new(Rc::new(Sink) as Rc<dyn SoftwareSurface>, 1280, 800);
    let (_, frame) = comp.compose(&mut wm, &mut presenter).unwrap();
    assert!(!frame.scene.primitives().iter().any(|p| matches!(p, ScenePrimitive::Shadow(_))));
    assert!(!frame.alpha_capable);
    assert!(frame.diagnostics.contains(&GpuiDiagnostic::ShadowUnsupported));
    assert!(frame.diagnostics.contains(&GpuiDiagnostic::OpacityUnsupported));
}

#[test]
fn opacity_scales_body_alpha_only_when_alpha_capable() {
    let wm = manager();
    let t = theme(Preset::Dark, 4);
    let focused = wm.focused().unwrap();
    let caps = PresenterCapabilities { alpha: true, ..CAPS_NONE };
    let frame = GpuiCompositor::with_style(wm.screen(), style(&t).with_opacity(80, 40), caps)
        .build_frame(&wm);
    assert!(frame.alpha_capable);
    for id in wm.visible_windows() {
        let f = id == focused;
        let g = WindowGeometry::new(wm.window(id).unwrap().rect, 4, true);
        let body = quad_at(&frame, g.content()).unwrap();
        let base = t.window_background(f);
        let want = Rgba { a: scale_alpha(base.a, if f { 80 } else { 40 }), ..base };
        assert_eq!(body.background, c(want));
        assert_eq!(
            quad_at(&frame, g.titlebar().unwrap()).unwrap().background,
            c(t.rgba(ColorRole::TitleBg))
        );
    }
    assert!(frame.diagnostics.is_empty());

    let opaque = GpuiCompositor::with_style(wm.screen(), style(&t).with_opacity(80, 40), CAPS_NONE)
        .build_frame(&wm);
    let g = WindowGeometry::new(wm.window(focused).unwrap().rect, 4, true);
    assert_eq!(
        quad_at(&opaque, g.content()).unwrap().background,
        c(t.rgba(ColorRole::WindowBg))
    );
}

#[test]
fn translucent_external_surfaces_stay_opaque_zero_copy_and_are_diagnosed() {
    let mut wm = manager();
    wm.window_mut(2).unwrap().bind_gpu(0xDEAD_BEEF, 640, 480);
    let t = theme(Preset::Dark, 3);
    let caps = PresenterCapabilities { alpha: true, ..CAPS_NONE };
    let frame = GpuiCompositor::with_style(wm.screen(), style(&t).with_opacity(70, 70), caps)
        .build_frame(&wm);
    assert_eq!(frame.gpu_surfaces.len(), 1);
    let g = WindowGeometry::new(wm.window(2).unwrap().rect, 3, true);
    let surface = frame.gpu_surfaces[0];
    assert_eq!(
        (surface.window_id, surface.gpu_res_id, surface.dest),
        (2, 0xDEAD_BEEF, g.content())
    );
    assert_eq!(
        quad_at(&frame, g.content()).unwrap().background,
        c(t.rgba(ColorRole::GpuPlaceholder))
    );
    assert!(frame.diagnostics.contains(&GpuiDiagnostic::ExternalSurfaceOpaque(2)));
    assert!(!frame.diagnostics.contains(&GpuiDiagnostic::ExternalSurfaceOpaque(1)));

    let full = GpuiCompositor::with_style(wm.screen(), style(&t), caps).build_frame(&wm);
    assert!(full.diagnostics.is_empty());
}

#[test]
fn wallpaper_texture_is_used_only_with_polychrome_support() {
    let wm = manager();
    let t = theme(Preset::Light, 4);
    let tile =
        AtlasTile { kind: AtlasKind::Polychrome, rect: AtlasRect::new(0, 0, 1280, 800), image: 7 };
    let caps = PresenterCapabilities { polychrome: true, ..CAPS_NONE };
    let mut comp = GpuiCompositor::with_style(wm.screen(), style(&t).with_wallpaper(true), caps);

    let pending = comp.build_frame(&wm);
    assert!(pending.diagnostics.contains(&GpuiDiagnostic::WallpaperUnsupported));
    assert_eq!(
        quad_at(&pending, wm.screen()).unwrap().background,
        c(t.rgba(ColorRole::Desktop))
    );

    comp.set_wallpaper_tile(Some(tile));
    let frame = comp.build_frame(&wm);
    let prims = frame.scene.primitives();
    assert!(
        matches!(&prims[0], ScenePrimitive::Quad(q) if q.bounds == wm.screen() && q.background == c(t.rgba(ColorRole::Desktop)))
    );
    assert!(
        matches!(&prims[1], ScenePrimitive::PolychromeSprite(s) if s.bounds == wm.screen() && s.clip == wm.screen() && s.tile == tile && s.opacity == 1.0)
    );
    assert!(frame.diagnostics.is_empty());

    let plain = GpuiCompositor::with_style(wm.screen(), style(&t).with_wallpaper(true), CAPS_NONE);
    let mut plain = plain;
    plain.set_wallpaper_tile(Some(tile));
    let fallback = plain.build_frame(&wm);
    assert!(
        !fallback
            .scene
            .primitives()
            .iter()
            .any(|p| matches!(p, ScenePrimitive::PolychromeSprite(_)))
    );
    assert_eq!(fallback.diagnostics, vec![GpuiDiagnostic::WallpaperUnsupported]);
}

#[test]
fn style_from_resolved_carries_every_effect() {
    let resolved = r9_desktop_config::ResolvedDesktop::default();
    let s = GpuiStyle::from_resolved(&resolved);
    assert_eq!(s.theme, Theme::from_resolved(&resolved));
    assert_eq!(s.shadow, resolved.shadow);
    assert_eq!(
        (s.opacity_focused, s.opacity_unfocused),
        (resolved.opacity_focused, resolved.opacity_unfocused)
    );
    assert_eq!(s.wallpaper, resolved.wallpaper.is_some());
}

/// Records the composed scene for a backend declaring shadows and alpha.
#[derive(Default)]
struct RecordingPresenter {
    scene: Option<Scene>,
}

impl ScenePresenter for RecordingPresenter {
    fn resize(&mut self, _: u32, _: u32) -> Result<(), PresenterError> {
        Ok(())
    }
    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.scene = Some(scene.clone());
        Ok(PresentedFrame {
            presentation: Presentation::SoftwareFrame { width: 1280, height: 800 },
            width: 1280,
            height: 800,
            fence: None,
            software: false,
            primitives: scene.primitives().len(),
            draw_calls: 0,
            atlas_uploads: 0,
        })
    }
    fn uses_gpu(&self) -> bool {
        false
    }
    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities { shadows: true, alpha: true, polychrome: false }
    }
}

fn shadow_bounds(rect: Rectangle) -> Rectangle {
    Rectangle::from_coords(rect.min.x + 4, rect.min.y - 6, rect.max.x + 8, rect.max.y - 2)
}

fn shadows_of(prims: &[ScenePrimitive], bounds: Rectangle) -> Vec<(usize, &Shadow)> {
    prims
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            ScenePrimitive::Shadow(s) if s.bounds == bounds => Some((i, s)),
            _ => None,
        })
        .collect()
}

#[test]
fn translucent_bodies_do_not_show_their_own_shadow() {
    let mut wm = manager();
    let spec = shadow_spec();
    let comp = GpuiCompositor::with_style(
        wm.screen(),
        style(&theme(Preset::Dark, 3)).with_shadow(Some(spec.clone())).with_opacity(70, 50),
        CAPS_ALL,
    );
    let mut presenter = RecordingPresenter::default();
    let (_, frame) = comp.compose(&mut wm, &mut presenter).unwrap();
    assert!(frame.alpha_capable && frame.diagnostics.is_empty(), "{:?}", frame.diagnostics);
    let scene = presenter.scene.unwrap();
    let prims = scene.primitives();
    for id in wm.visible_windows() {
        let rect = wm.window(id).unwrap().rect;
        let extent = shadow_extent(rect, &spec).unwrap();
        // Prepaint normalizes every clip to bounds ∩ clip ∩ layer clip ∩ screen;
        // renderers clip shadows to the same effective region.
        let effective = shadow_bounds(rect).intersect(extent).unwrap();
        let parts = shadows_of(prims, shadow_bounds(rect));
        assert!(parts.len() > 1, "translucent window {id} splits its shadow");
        let body = WindowGeometry::new(rect, 3, true).content();
        let body_at = prims
            .iter()
            .position(|p| matches!(p, ScenePrimitive::Quad(q) if q.bounds == body))
            .unwrap();
        assert!(parts.iter().all(|(i, _)| *i < body_at), "shadow precedes the body");
        // Every effective pixel is shadowed exactly once outside the footprint
        // and never inside it; the complete phased scene matches a fresh prepaint.
        for y in effective.min.y..effective.max.y {
            for x in effective.min.x..effective.max.x {
                let p = Point::new(x, y);
                let hits = parts.iter().filter(|(_, s)| s.clip.contains(p)).count();
                assert_eq!(hits, usize::from(!rect.contains(p)), "window {id} pixel ({x},{y})");
            }
        }
        for (_, s) in &parts {
            assert!(extent.contains_rect(s.clip));
            assert!(effective.contains_rect(s.clip));
            assert_eq!((s.blur_radius, s.color), (10.0, c(spec.color)));
        }
    }
}

#[test]
fn opaque_bodies_keep_a_single_shadow_on_an_alpha_backend() {
    let mut wm = manager();
    let spec = shadow_spec();
    let comp = GpuiCompositor::with_style(
        wm.screen(),
        style(&theme(Preset::Dark, 3)).with_shadow(Some(spec.clone())),
        CAPS_ALL,
    );
    let mut presenter = RecordingPresenter::default();
    comp.compose(&mut wm, &mut presenter).unwrap();
    let scene = presenter.scene.unwrap();
    for id in wm.visible_windows() {
        let rect = wm.window(id).unwrap().rect;
        let extent = shadow_extent(rect, &spec).unwrap();
        let effective = shadow_bounds(rect).intersect(extent).unwrap();
        let parts = shadows_of(scene.primitives(), shadow_bounds(rect));
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].1.clip, effective);
    }
}


#[test]
fn rounded_theme_emits_rounded_border_body_bevel_and_shadow() {
    let mut wm = manager();
    let mut resolved = ResolvedDesktop {
        palette: Palette::preset(Preset::Dark),
        border_width: 4,
        window_corner_radius: 12,
        window_bevel: true,
        shadow: Some(shadow_spec()),
        ..ResolvedDesktop::default()
    };
    resolved.palette = Palette::preset(Preset::Dark);
    wm.apply_style(&resolved);
    let t = Theme::from_resolved(&resolved);
    let comp = GpuiCompositor::with_style(wm.screen(), GpuiStyle::from_resolved(&resolved), CAPS_ALL);
    let frame = comp.build_frame(&wm);
    let focused = wm.focused().unwrap();
    let win = wm.window(focused).unwrap();
    let g = WindowGeometry::new(win.rect, 4, true).with_radius(12);
    let outer = quads(&frame)
        .into_iter()
        .rev()
        .find(|q| q.bounds == g.outer() && q.clip == q.bounds)
        .expect("outer rounded border quad");
    assert_eq!(outer.corner_radii, [12.0; 4]);
    assert_eq!(outer.background, c(t.border(true)));
    let base = t.border(true);
    let bevels: Vec<&Quad> = quads(&frame)
        .into_iter()
        .filter(|q| q.bounds == g.outer() && q.clip != q.bounds)
        .collect();
    assert!(bevels.iter().any(|q| q.background == c(bevel_highlight(base))), "{bevels:?}");
    assert!(bevels.iter().any(|q| q.background == c(bevel_shadow(base))), "{bevels:?}");
    let title = quad_at(&frame, g.titlebar().unwrap()).expect("rounded title");
    let r = g.inner_radius() as f32;
    assert_eq!(title.corner_radii, [r, r, 0.0, 0.0]);
    let content = quad_at(&frame, g.content()).expect("rounded content");
    assert_eq!(content.corner_radii, [0.0, 0.0, r, r]);
    let shadows: Vec<&Shadow> = frame
        .scene
        .primitives()
        .iter()
        .filter_map(|p| if let ScenePrimitive::Shadow(s) = p { Some(s) } else { None })
        .collect();
    assert!(shadows.iter().any(|s| s.corner_radius == 12.0), "{shadows:?}");
    // Classic radius 0 keeps the exact four border strips and square content.
    let classic = theme(Preset::Dark, 4);
    let wm2 = manager();
    let frame2 = GpuiCompositor::with_style(wm2.screen(), style(&classic), CAPS_NONE).build_frame(&wm2);
    let g2 = WindowGeometry::new(wm2.window(wm2.focused().unwrap()).unwrap().rect, 4, true);
    assert_eq!(quad_at(&frame2, g2.content()).unwrap().corner_radii, [0.0; 4]);
    assert_eq!(quads(&frame2).into_iter().filter(|q| q.bounds == g2.border_strips()[0]).count(), 1);
}
