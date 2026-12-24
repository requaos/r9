mod support;

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use r9_draw::{Color, Rectangle};
use r9_gpui::gpu::gpu_available;
use r9_gpui::{
    AtlasKind, Bounds, ClipboardItem, GpuStatus, GpuWindowFactory, MonochromeSprite, Platform,
    PolychromeSprite, Presentation, Quad, R9Platform, Scene, ScenePipelines, Shadow, Size,
    Underline, VenusWindowFactory, WindowOptions, WindowRenderPath, px,
};
use r9_venus::GpuContext;
use support::{MockDraw, MockGpu, MockWsys, display_with_draw, make_tile, test_display};

fn all_primitives_scene() -> Scene {
    let bounds = Rectangle::from_coords(0, 0, 64, 64);
    let mut scene = Scene::new(bounds);
    scene.background = Color::WHITE;
    scene
        .push(r9_gpui::ScenePrimitive::Quad(
            Quad::new(Rectangle::from_coords(2, 2, 62, 30), Color::RED)
                .with_border(Color::BLUE, [1.0, 1.0, 1.0, 1.0])
                .with_radius([4.0, 4.0, 4.0, 4.0]),
        ))
        .push(r9_gpui::ScenePrimitive::Shadow(Shadow::new(
            Rectangle::from_coords(4, 32, 60, 60),
            Color::BLACK,
            6.0,
        )))
        .push(r9_gpui::ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
            Rectangle::from_coords(6, 6, 14, 14),
            make_tile(AtlasKind::Monochrome),
            Color::WHITE,
        )))
        .push(r9_gpui::ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
            Rectangle::from_coords(16, 6, 24, 14),
            make_tile(AtlasKind::Polychrome),
        )))
        .push(r9_gpui::ScenePrimitive::Underline(Underline::new(
            Rectangle::from_coords(2, 58, 62, 60),
            Color::GREEN,
            1.0,
        )));
    scene
}

fn software_platform(mock: &MockWsys, draw: MockDraw, scale: f32) -> R9Platform {
    let surface: Rc<dyn r9_gpui::SoftwareSurface> = Rc::new(display_with_draw(draw, 800, 600));
    R9Platform::with_parts(
        "test",
        Rc::new(mock.clone()),
        surface,
        None,
        test_display(800, 600, scale),
    )
}

fn venus_platform(
    mock: &MockWsys,
    draw: MockDraw,
    gpu: MockGpu,
) -> (R9Platform, Arc<GpuContext<MockGpu>>) {
    let ctx = GpuContext::open(gpu).expect("gpu context");
    let factory = VenusWindowFactory::new(Arc::clone(&ctx), ScenePipelines::default(), 1);
    let surface: Rc<dyn r9_gpui::SoftwareSurface> = Rc::new(display_with_draw(draw, 800, 600));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(factory);
    let platform = R9Platform::with_parts(
        "test",
        Rc::new(mock.clone()),
        surface,
        Some(factory),
        test_display(800, 600, 1.0),
    );
    (platform, ctx)
}

#[test]
fn window_creation_resize_and_bind_gpu_use_wsys_wctl() {
    let mock = MockWsys::new();
    let draw = MockDraw::new();
    let platform = software_platform(&mock, draw, 1.0);

    let window = platform.open_window(WindowOptions::new("editor", 320, 200)).expect("window");
    assert_eq!(window.id(), 1);
    assert_eq!(
        window.bounds(),
        Bounds::new(r9_gpui::Point::new(px(0.0), px(0.0)), Size::new(px(320.0), px(200.0)))
    );
    assert_eq!(mock.state.borrow().windows[&1], Rectangle::from_coords(0, 0, 320, 200));
    assert_eq!(mock.state.borrow().labels[&1], "editor");
    assert_eq!(mock.commands_to(1), vec![String::from("label editor\n")]);
    assert_eq!(mock.state.borrow().paths[0], Path::new("/dev/wsys/1/wctl"));

    window.resize(Size::new(px(400.0), px(300.0))).expect("resize");
    assert_eq!(window.bounds().size, Size::new(px(400.0), px(300.0)));
    assert_eq!(
        mock.last_command().as_deref(),
        Some("resize -minx 0 -miny 0 -maxx 400 -maxy 300\n")
    );

    window.present_venus(77, 400, 300, None).expect("bind");
    assert_eq!(mock.last_command().as_deref(), Some("bind-gpu 77 400 300\n"));
    assert!(mock.state.borrow().paths.iter().all(|path| path == Path::new("/dev/wsys/1/wctl")));

    window.set_title("renamed").expect("label");
    assert_eq!(mock.last_command().as_deref(), Some("label renamed\n"));
}

#[test]
fn reload_config_writes_reload_to_the_windows_own_wctl() {
    let mock = MockWsys::new();
    let platform = software_platform(&mock, MockDraw::new(), 1.0);
    let window = platform.open_window(WindowOptions::new("reload", 320, 200)).expect("window");
    window.reload_config().expect("reload");
    assert_eq!(mock.last_command().as_deref(), Some("reload\n"));
    assert_eq!(
        mock.commands_to(1),
        vec![String::from("label reload\n"), String::from("reload\n")]
    );
}

#[test]
fn dpi_scale_maps_logical_bounds_to_device_wctl_rects() {
    let mock = MockWsys::new();
    let platform = software_platform(&mock, MockDraw::new(), 2.0);
    let window = platform.open_window(WindowOptions::new("hidpi", 200, 100)).expect("window");
    assert_eq!(window.scale_factor(), 2.0);
    assert_eq!(window.bounds().size, Size::new(px(200.0), px(100.0)));
    assert_eq!(mock.state.borrow().windows[&1], Rectangle::from_coords(0, 0, 400, 200));

    window.resize(Size::new(px(300.0), px(250.0))).expect("resize");
    assert_eq!(
        mock.last_command().as_deref(),
        Some("resize -minx 0 -miny 0 -maxx 600 -maxy 500\n")
    );
}

#[test]
fn clipboard_snarf_round_trips_through_dev_snarf() {
    let mock = MockWsys::new();
    let platform = software_platform(&mock, MockDraw::new(), 1.0);
    assert_eq!(platform.read_clipboard().unwrap(), None);

    let item = ClipboardItem::new_string("1+2 cut\n1+3 paste");
    platform.write_clipboard(&item).unwrap();
    assert_eq!(mock.snarf(), "1+2 cut\n1+3 paste");
    assert_eq!(platform.read_clipboard().unwrap(), Some(item));

    platform.write_clipboard(&ClipboardItem::new_string("")).unwrap();
    assert_eq!(platform.read_clipboard().unwrap(), None);
}

#[test]
fn venus_scene_is_submitted_presented_and_fence_waited() {
    let mock = MockWsys::new();
    let gpu = MockGpu::new();
    let gpu_state = gpu.shared();
    let (platform, ctx) = venus_platform(&mock, MockDraw::new(), gpu);
    assert_eq!(platform.gpu_status(), GpuStatus::Venus);

    let window = platform.open_window(WindowOptions::new("venus", 64, 64)).expect("window");
    let scene = all_primitives_scene();
    let frame = window.draw(&scene).expect("venus frame");

    assert!(frame.uses_gpu());
    assert!(!frame.software);
    assert_eq!(frame.primitives, 5);
    assert_eq!(frame.draw_calls, 6, "background clear draw + five primitive draws");
    assert!(frame.fence.is_some());
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    assert!(window.uses_gpu());
    assert_eq!(window.last_frame(), Some(frame.clone()));
    let venus_id = match frame.presentation {
        Presentation::VenusResource(id) => id,
        other => panic!("expected VenusResource presentation, got {other:?}"),
    };
    assert!(mock.has_command(&format!("bind-gpu {venus_id}")));

    ctx.wait_fence(frame.fence.unwrap()).expect("fence retired");
    let state = gpu_state.borrow();
    assert!(state.fence_last >= 1);
    assert!(state.fence_completed >= state.fence_last);
    assert!(!state.cmd_bytes().is_empty(), "Venus command stream was submitted");
    let header = r9_venus::wire::parse_header(&state.cmd_bytes()).expect("known first command");
    assert_eq!(header.cmd_type, r9_venus::wire::VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9);
    assert!(!state.blobs.is_empty(), "the render target remains allocated");
}

#[test]
fn absent_gpu_selects_the_r9_draw_fallback() {
    let mock = MockWsys::new();
    let draw = MockDraw::new();
    let bytes = Rc::clone(&draw.bytes);
    let platform = software_platform(&mock, draw, 1.0);
    assert_eq!(platform.gpu_status(), GpuStatus::SoftwareFallback);
    assert!(!gpu_available(Path::new("/definitely/no/gpu/here")));

    let window = platform.open_window(WindowOptions::new("cpu", 64, 64)).expect("window");
    let frame = window.draw(&all_primitives_scene()).expect("cpu frame");
    assert!(frame.software);
    assert_eq!(frame.presentation, Presentation::SoftwareFrame { width: 64, height: 64 });
    assert_eq!(frame.fence, None);
    assert_eq!(frame.draw_calls, 5);
    assert_eq!(window.render_path(), WindowRenderPath::Software);
    assert!(!window.uses_gpu());
    assert!(!mock.has_command("bind-gpu"), "software frames never publish a Venus id");

    let bytes = bytes.borrow();
    assert!(bytes.contains(&b'b'), "image allocation opcode");
    assert!(bytes.contains(&b'd'), "draw opcode");
    assert!(bytes.ends_with(b"v"), "flush opcode");
}

#[test]
fn venus_render_failure_switches_to_software_atomically() {
    let mock = MockWsys::new();
    let gpu = MockGpu::new();
    let gpu_state = gpu.shared();
    let (platform, _ctx) = venus_platform(&mock, MockDraw::new(), gpu);
    let window = platform.open_window(WindowOptions::new("fallback", 64, 64)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);

    gpu_state.borrow_mut().fail_cmd = true;
    let frame = window.draw(&all_primitives_scene()).expect("fallback frame");
    assert!(frame.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert!(!window.uses_gpu());
    assert!(!mock.has_command("bind-gpu"));

    gpu_state.borrow_mut().fail_cmd = false;
    let again = window.draw(&all_primitives_scene()).expect("sticky software frame");
    assert!(again.software);
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
}

#[test]
fn venus_resize_failure_also_switches_to_software() {
    let mock = MockWsys::new();
    let gpu = MockGpu::new();
    let gpu_state = gpu.shared();
    let (platform, _ctx) = venus_platform(&mock, MockDraw::new(), gpu);
    let window =
        platform.open_window(WindowOptions::new("resize-fallback", 64, 64)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Venus);

    gpu_state.borrow_mut().fail_blob = true;
    window.resize(Size::new(px(80.0), px(80.0))).expect("resize falls back");
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert_eq!(window.bounds().size, Size::new(px(80.0), px(80.0)));
    assert!(mock.has_command("resize -minx 0 -miny 0 -maxx 80 -maxy 80"));
    let frame = window.draw(&all_primitives_scene()).expect("software frame");
    assert!(frame.software);
}

#[test]
fn platform_lists_displays_and_windows() {
    let mock = MockWsys::new();
    let platform = software_platform(&mock, MockDraw::new(), 1.0);
    assert_eq!(platform.displays().len(), 1);
    assert_eq!(platform.primary_display().scale_factor(), 1.0);
    let first = platform.open_window(WindowOptions::new("a", 10, 10)).unwrap();
    let second = platform.open_window(WindowOptions::new("b", 20, 20)).unwrap();
    assert_eq!(platform.windows().len(), 2);
    assert_eq!(platform.window(first.id()).unwrap().id(), 1);
    assert_eq!(platform.window(second.id()).unwrap().id(), 2);
    assert_eq!(Platform::primary_display(&platform).unwrap().display_id(), 0);
}
