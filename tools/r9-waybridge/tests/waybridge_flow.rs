mod support;

use r9_waybridge::wl_wire::{Interface, Message, shm_format};
use support::{
    BUFFER, Harness, POOL, SURFACE, TOPLEVEL, XDG_SURFACE, decode_event, frames_with,
    parse_array_u32, parse_i32, parse_str, parse_u32,
};

#[test]
fn simulated_client_emits_exact_rio_commands_and_pixel_upload() {
    let mut harness = Harness::new();
    let pixels: Vec<u8> = (0..(200 * 150))
        .flat_map(|index| {
            let value = (index % 251) as u8;
            [value, value.wrapping_add(1), 0x40, 0xff]
        })
        .collect();
    harness.set_shm(pixels.clone());
    harness.map();

    assert_eq!(harness.bridge.host().allocs(), &[(100, 200, 150)]);
    assert_eq!(
        harness.wctl(),
        vec![String::from("label Firefox (Linux)"), String::from("resize -dx 208 -dy 180")]
    );

    let draw = harness.bridge.host().draw_log();
    assert_eq!(draw.len(), 4, "expected b/y/d/v upload, got {draw:?}");
    assert_eq!(draw[0].1.first().copied(), Some(b'b'));
    assert_eq!(draw[1].1.first().copied(), Some(b'y'));
    assert_eq!(draw[2].1.first().copied(), Some(b'd'));
    assert_eq!(draw[3].1, vec![b'v']);

    let alloc = &draw[0].1;
    assert_eq!(alloc.len(), 51);
    assert_eq!(u32::from_le_bytes(alloc[1..5].try_into().unwrap()), 0x4000_0064);
    // a8r8g8b8: wl_shm ARGB8888 rows (B,G,R,A bytes) load unswizzled.
    assert_eq!(u32::from_le_bytes(alloc[10..14].try_into().unwrap()), 0x4808_1828);
    assert_eq!(i32::from_le_bytes(alloc[43..47].try_into().unwrap()), 0x3fff_ffff);

    let load = &draw[1].1;
    assert_eq!(load.len(), 21 + pixels.len());
    assert_eq!(u32::from_le_bytes(load[1..5].try_into().unwrap()), 0x4000_0064);
    assert_eq!(
        [
            i32::from_le_bytes(load[5..9].try_into().unwrap()),
            i32::from_le_bytes(load[9..13].try_into().unwrap()),
            i32::from_le_bytes(load[13..17].try_into().unwrap()),
            i32::from_le_bytes(load[17..21].try_into().unwrap()),
        ],
        [0, 0, 200, 150]
    );
    assert_eq!(&load[21..], pixels.as_slice());

    let blit = &draw[2].1;
    assert_eq!(blit.len(), 45, "draw(3) d: dst src mask R sp mp");
    assert_eq!(&blit[29..45], &[0u8; 16]);
    assert_eq!(
        [
            i32::from_le_bytes(blit[13..17].try_into().unwrap()),
            i32::from_le_bytes(blit[17..21].try_into().unwrap()),
            i32::from_le_bytes(blit[21..25].try_into().unwrap()),
            i32::from_le_bytes(blit[25..29].try_into().unwrap()),
        ],
        [100, 106, 300, 256]
    );

    let out = harness.take();
    let releases = frames_with(&out, Interface::WlBuffer, 0);
    assert_eq!(releases.len(), 1);
    let (object, args) = decode_event(&releases[0], Interface::WlBuffer, 0);
    assert_eq!(object, BUFFER);
    assert!(args.is_empty());
}

#[test]
fn dmabuf_buffer_uses_three_argument_bind_gpu() {
    let mut harness = Harness::new();
    harness.bridge.register_gpu_buffer(BUFFER, 2051);
    harness.map();

    assert_eq!(
        harness.wctl(),
        vec![
            String::from("label Firefox (Linux)"),
            String::from("resize -dx 208 -dy 180"),
            String::from("bind-gpu 2051 200 150"),
        ]
    );
    assert!(harness.bridge.host().draw_log().is_empty());
}

#[test]
fn xrgb_buffers_gain_opaque_alpha() {
    let mut harness = Harness::with_buffer(2, 2, shm_format::XRGB8888);
    harness.set_shm(vec![0u8; 16]);
    harness.map();

    let draw = harness.bridge.host().draw_log();
    assert_eq!(draw[1].1.first().copied(), Some(b'y'));
    let payload = &draw[1].1[21..];
    assert_eq!(payload.len(), 16);
    assert!(payload.chunks_exact(4).all(|pixel| pixel[3] == 0xff));
}

#[test]
fn title_changes_after_mapping_relabel_the_window() {
    let mut harness = Harness::new();
    harness.map();
    harness.bridge.host_mut().clear_logs();

    harness.set_title("Firefox Nightly");
    assert_eq!(harness.wctl(), vec![String::from("label Firefox Nightly (Linux)")]);
}

#[test]
fn app_id_is_the_label_when_title_is_empty() {
    let mut harness = Harness::with_buffer(64, 48, shm_format::ARGB8888);
    harness.set_app_id("org.example.Term");
    harness.set_title("");
    harness.map();
    assert_eq!(harness.wctl()[0], "label org.example.Term (Linux)");
}

#[test]
fn title_labels_are_sanitised_against_wctl_injection() {
    let mut harness = Harness::with_buffer(64, 48, shm_format::ARGB8888);
    harness.set_title("evil\nlabel injected");
    harness.map();
    assert_eq!(harness.wctl()[0], "label evil label injected (Linux)");
}

#[test]
fn initial_configure_precedes_the_first_buffer() {
    let mut harness = Harness::new();
    assert!(harness.take().is_empty());

    harness.commit_empty();
    let out = harness.take();
    assert_eq!(out.len(), 2, "configure sequence: {out:?}");

    let (object, args) = decode_event(&out[0], Interface::XdgToplevel, 0);
    assert_eq!(object, TOPLEVEL);
    assert_eq!(parse_i32(&args[0]), 640);
    assert_eq!(parse_i32(&args[1]), 480);
    assert_eq!(parse_array_u32(&args[2]), Vec::<u32>::new());

    let (object, args) = decode_event(&out[1], Interface::XdgSurface, 0);
    assert_eq!(object, XDG_SURFACE);
    let serial = parse_u32(&args[0]);
    assert!(serial > 0);

    harness.send(
        XDG_SURFACE,
        Interface::XdgSurface,
        4,
        &[r9_waybridge::wl_wire::Arg::Uint(serial)],
    );
    harness.set_shm(vec![0u8; 200 * 150 * 4]);
    harness.map();
    assert_eq!(harness.bridge.host().allocs().len(), 1);
}

#[test]
fn registry_advertises_the_bridge_globals_in_order() {
    let mut harness = Harness::new();
    harness.send(
        support::DISPLAY,
        Interface::WlDisplay,
        1,
        &[r9_waybridge::wl_wire::Arg::NewId(20)],
    );
    let out = harness.take();
    let mut names = Vec::new();
    for frame in out {
        let (object, args) = decode_event(&frame, Interface::WlRegistry, 0);
        assert_eq!(object, 20);
        names.push((parse_u32(&args[0]), parse_str(&args[1]), parse_u32(&args[2])));
    }
    assert_eq!(
        names,
        vec![
            (1, String::from("wl_compositor"), 4),
            (2, String::from("wl_shm"), 1),
            (3, String::from("wl_seat"), 7),
            (4, String::from("xdg_wm_base"), 3),
            (5, String::from("wl_data_device_manager"), 3),
        ]
    );
}

#[test]
fn malformed_client_requests_are_refused_without_panicking() {
    let mut harness = Harness::new();
    assert!(harness.bridge.handle_frame(&[0u8; 5]).is_err());
    assert!(harness.bridge.handle_frame(&[0u8; 8]).is_err());
    let bad = Message { object_id: SURFACE, opcode: 99, args: vec![] }.encode().unwrap();
    assert!(harness.bridge.handle_frame(&bad).is_err());
    let duplicate =
        Message { object_id: 3, opcode: 0, args: vec![r9_waybridge::wl_wire::Arg::NewId(BUFFER)] }
            .encode()
            .unwrap();
    assert!(harness.bridge.handle_frame(&duplicate).is_err());

    harness.set_shm(vec![0u8; 200 * 150 * 4]);
    harness.map();
    assert_eq!(harness.bridge.host().allocs().len(), 1);
}

#[test]
fn destroy_paths_emit_rio_delete_once() {
    let mut harness = Harness::new();
    harness.map();
    harness.bridge.host_mut().clear_logs();

    harness.destroy_toplevel();
    assert_eq!(harness.wctl(), vec![String::from("delete")]);
    harness.destroy_surface();
    assert_eq!(harness.wctl(), vec![String::from("delete")]);
}

#[test]
fn shm_pool_and_buffer_objects_are_tracked() {
    let mut harness = Harness::new();
    harness.set_shm(vec![0u8; 200 * 150 * 4]);
    harness.map();
    assert_eq!(harness.bridge.host().allocs().len(), 1);
    harness.send(POOL, Interface::WlShmPool, 1, &[]);
    harness.send(BUFFER, Interface::WlBuffer, 0, &[]);
    harness.destroy_toplevel();
    harness.destroy_surface();
    let _ = POOL;
}

#[test]
fn null_buffer_commit_hides_and_remap_unhides() {
    let mut harness = Harness::new();
    harness.set_shm(vec![0u8; 200 * 150 * 4]);
    harness.map();
    harness.bridge.host_mut().clear_logs();

    harness.send(
        SURFACE,
        Interface::WlSurface,
        1,
        &[
            r9_waybridge::wl_wire::Arg::Object(0),
            r9_waybridge::wl_wire::Arg::Int(0),
            r9_waybridge::wl_wire::Arg::Int(0),
        ],
    );
    harness.send(SURFACE, Interface::WlSurface, 6, &[]);
    assert_eq!(harness.wctl(), vec![String::from("hide")]);

    harness.bridge.host_mut().clear_logs();
    harness.attach();
    harness.commit();
    assert_eq!(
        harness.wctl(),
        vec![String::from("unhide"), String::from("resize -dx 208 -dy 180")]
    );
    let draw = harness.bridge.host().draw_log();
    assert_eq!(draw.len(), 3, "remap reuses the existing draw image");
    assert_eq!(draw[0].1.first().copied(), Some(b'y'));
    assert_eq!(draw[1].1.first().copied(), Some(b'd'));
    assert_eq!(draw[2].1, b"v");
}

#[test]
fn surface_frame_callbacks_complete_on_commit() {
    let mut harness = Harness::new();
    harness.send(SURFACE, Interface::WlSurface, 3, &[r9_waybridge::wl_wire::Arg::NewId(30)]);
    harness.commit_empty();
    let out = harness.take();
    let done = frames_with(&out, Interface::WlCallback, 0);
    assert_eq!(done.len(), 1);
    let (object, args) = decode_event(&done[0], Interface::WlCallback, 0);
    assert_eq!(object, 30);
    assert_eq!(parse_u32(&args[0]), 0);
}

#[test]
fn display_sync_completes_immediately() {
    let mut harness = Harness::new();
    harness.send(
        support::DISPLAY,
        Interface::WlDisplay,
        0,
        &[r9_waybridge::wl_wire::Arg::NewId(31)],
    );
    let out = harness.take();
    let done = frames_with(&out, Interface::WlCallback, 0);
    assert_eq!(done.len(), 1);
    let (object, _) = decode_event(&done[0], Interface::WlCallback, 0);
    assert_eq!(object, 31);
    assert!(frames_with(&out, Interface::WlDisplay, 1).is_empty());
}

#[test]
fn destroying_a_surface_frees_its_draw_image_before_delete() {
    let mut harness = Harness::new();
    harness.set_shm(vec![0u8; 200 * 150 * 4]);
    harness.map();
    harness.bridge.host_mut().clear_logs();

    harness.destroy_toplevel();
    let draw = harness.bridge.host().draw_log();
    assert_eq!(draw.len(), 1);
    assert_eq!(draw[0].1.first().copied(), Some(b'f'));
    assert_eq!(harness.wctl(), vec![String::from("delete")]);
}

#[test]
fn guest_selection_source_is_tracked_for_snarf_publication() {
    let mut harness = Harness::new();
    harness.send(
        support::DATA_MANAGER,
        Interface::WlDataDeviceManager,
        0,
        &[r9_waybridge::wl_wire::Arg::NewId(20)],
    );
    harness.send(
        20,
        Interface::WlDataSource,
        0,
        &[r9_waybridge::wl_wire::Arg::String(String::from("text/plain"))],
    );
    harness.send(
        support::DATA_DEVICE,
        Interface::WlDataDevice,
        1,
        &[r9_waybridge::wl_wire::Arg::Object(20), r9_waybridge::wl_wire::Arg::Uint(7)],
    );
    assert_eq!(harness.bridge.selection_source(), Some(20));
    assert_eq!(harness.bridge.selection_mimes(), Some(["text/plain".to_owned()].as_slice()));

    harness.send(
        support::DATA_DEVICE,
        Interface::WlDataDevice,
        1,
        &[r9_waybridge::wl_wire::Arg::Object(0), r9_waybridge::wl_wire::Arg::Uint(8)],
    );
    assert_eq!(harness.bridge.selection_source(), None);
}
