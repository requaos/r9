//! Host pins for the P0 `#G/mali` and `#G/npu` namespace scaffolding and
//! the compute-only NPU isolation boundary.  This binary never publishes a
//! Mali or NPU backend, so every backend-dependent operation must fail with
//! a typed "not bound" error.

use std::sync::Mutex;

use port::dat::{ORDWR, OREAD, OWRITE, QTDIR};
use port::devgpu::{
    self, NODE_BLOB, NODE_CLONE, NODE_CMD, NODE_CTL, NODE_CTXDIR, NODE_FENCE, NODE_MALI,
    NODE_MALI_BLOB, NODE_MALI_CLONE, NODE_MALI_CMD, NODE_MALI_CTL, NODE_MALI_CTXDIR,
    NODE_MALI_DISPLAY, NODE_MALI_DISPLAY_DAMAGE, NODE_MALI_DISPLAY_EDID, NODE_MALI_DISPLAY_MODE,
    NODE_MALI_DISPLAY_PRESENT, NODE_MALI_FENCE, NODE_MALI_STATS, NODE_NPU, NODE_NPU_CLONE,
    NODE_NPU_CTL, NODE_NPU_CTXDIR, NODE_NPU_FENCE, NODE_NPU_INFO, NODE_NPU_MODEL, NODE_NPU_STATS,
    NODE_NPU_SUBMIT, NODE_NPU_TENSOR, NODE_ROOT, NODE_STATE_BIN, NODE_V3D, NODE_V3D_CTL,
    NODE_V3D_FENCE, NODE_V3D_INFO, NODE_V3D_STATS, qid_ctx, qid_node, qid_path,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_text(chan: &mut port::dat::Chan) -> String {
    let mut buf = [0u8; 4096];
    let n = devgpu::read(chan, &mut buf, u64::MAX).expect("read") as usize;
    String::from_utf8(buf[..n].to_vec()).expect("utf8")
}

fn read_all_stream(chan: &mut port::dat::Chan, chunk: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; chunk];
    loop {
        let n = devgpu::read(chan, &mut buf, u64::MAX).expect("stream read") as usize;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn listing_names(bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        assert!(at + 43 <= bytes.len(), "truncated stat record at {at}");
        let size = u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize;
        let total = size + 2;
        assert!(total >= 43, "short stat record at {at}");
        assert!(at + total <= bytes.len(), "stat record overruns listing");
        let nlen = u16::from_le_bytes([bytes[at + 41], bytes[at + 42]]) as usize;
        let name_at = at + 43;
        let name = String::from_utf8(bytes[name_at..name_at + nlen].to_vec()).expect("utf8 name");
        names.push(name);
        at += total;
    }
    names
}

fn stat_name(chan: &port::dat::Chan) -> String {
    let mut sb = [0u8; 512];
    let _n = devgpu::stat(chan, &mut sb).expect("stat") as usize;
    let nlen = u16::from_le_bytes([sb[41], sb[42]]) as usize;
    String::from_utf8(sb[43..43 + nlen].to_vec()).expect("utf8 name")
}

fn open_clone(
    root: &port::dat::Chan,
    ns: &[u8],
) -> (u32, port::dat::Chan, port::dat::Chan, port::dat::Chan) {
    let dir = devgpu::walk(root, ns).expect("walk namespace");
    assert_eq!(dir.qid.typ, QTDIR);
    let clone = devgpu::walk(&dir, b"clone").expect("walk clone");
    let mut clone = devgpu::open(&clone, ORDWR).expect("open clone");
    let text = read_text(&mut clone);
    let id: u32 = text.trim().parse().expect("context id");
    let ctx = devgpu::walk(&dir, id.to_string().as_bytes()).expect("walk ctx dir");
    assert_eq!(ctx.qid.typ, QTDIR);
    (id, clone, ctx, dir)
}

#[test]
fn qid_node_ranges_do_not_collide_with_venus_or_v3d() {
    let _lock = lock();
    let all = [
        NODE_ROOT,
        NODE_CLONE,
        NODE_CTXDIR,
        NODE_CTL,
        NODE_CMD,
        NODE_BLOB,
        NODE_FENCE,
        NODE_STATE_BIN,
        NODE_V3D,
        NODE_V3D_CTL,
        NODE_V3D_INFO,
        NODE_V3D_FENCE,
        NODE_V3D_STATS,
        NODE_MALI,
        NODE_MALI_CLONE,
        NODE_MALI_DISPLAY,
        NODE_MALI_DISPLAY_MODE,
        NODE_MALI_DISPLAY_EDID,
        NODE_MALI_DISPLAY_PRESENT,
        NODE_MALI_DISPLAY_DAMAGE,
        NODE_MALI_CTXDIR,
        NODE_MALI_CTL,
        NODE_MALI_CMD,
        NODE_MALI_BLOB,
        NODE_MALI_FENCE,
        NODE_MALI_STATS,
        NODE_NPU,
        NODE_NPU_CLONE,
        NODE_NPU_CTXDIR,
        NODE_NPU_CTL,
        NODE_NPU_INFO,
        NODE_NPU_MODEL,
        NODE_NPU_TENSOR,
        NODE_NPU_SUBMIT,
        NODE_NPU_FENCE,
        NODE_NPU_STATS,
    ];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b, "duplicate node byte {a:#x}");
        }
    }
    assert!((NODE_MALI..=NODE_MALI_STATS).contains(&NODE_MALI_CTL));
    assert!((NODE_NPU..=NODE_NPU_STATS).contains(&NODE_NPU_TENSOR));
    assert!(!(NODE_MALI..=NODE_MALI_STATS).contains(&NODE_V3D));
    assert!(!(NODE_NPU..=NODE_NPU_STATS).contains(&NODE_V3D));

    for id in [0u32, 1, 7, 0x00ff_ffff] {
        for node in all {
            let path = qid_path(id, node);
            assert_eq!(qid_ctx(path), id);
            assert_eq!(qid_node(path), node);
        }
    }
    assert_ne!(qid_path(3, NODE_CTL), qid_path(3, NODE_MALI_CTL));
    assert_ne!(qid_path(3, NODE_MALI_CTL), qid_path(3, NODE_NPU_CTL));
    assert_ne!(qid_path(3, NODE_NPU_TENSOR), qid_path(3, NODE_MALI_BLOB));
    assert_ne!(qid_path(3, NODE_CTXDIR), qid_path(3, NODE_MALI_CTXDIR));
    assert_ne!(qid_path(3, NODE_MALI_CTXDIR), qid_path(3, NODE_NPU_CTXDIR));
}

#[test]
fn root_stat_and_directory_listing_expose_mali_and_npu() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    assert_eq!(stat_name(&root), "#G");
    let mut dir = devgpu::open(&root, OREAD).expect("open root dir");
    let listing = read_all_stream(&mut dir, 13);
    let names = listing_names(&listing);
    assert!(names.contains(&"mali".to_string()), "{names:?}");
    assert!(names.contains(&"npu".to_string()), "{names:?}");

    let mali = devgpu::walk(&root, b"mali").expect("walk mali");
    assert_eq!(qid_node(mali.qid.path), NODE_MALI);
    assert_eq!(mali.qid.typ, QTDIR);
    assert_eq!(stat_name(&mali), "mali");
    let npu = devgpu::walk(&root, b"npu").expect("walk npu");
    assert_eq!(qid_node(npu.qid.path), NODE_NPU);
    assert_eq!(npu.qid.typ, QTDIR);
    assert_eq!(stat_name(&npu), "npu");

    let mut mali_dir = devgpu::open(&mali, OREAD).expect("open mali dir");
    let mali_names = listing_names(&read_all_stream(&mut mali_dir, 7));
    assert_eq!(mali_names, vec!["clone", "display"]);

    let mut npu_dir = devgpu::open(&npu, OREAD).expect("open npu dir");
    let npu_names = listing_names(&read_all_stream(&mut npu_dir, 5));
    assert_eq!(npu_names, vec!["clone"]);
}

#[test]
fn mali_namespace_shape_and_display_absence() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    let (id, clone, ctx, _dir) = open_clone(&root, b"mali");
    assert_ne!(id, 0);
    assert_eq!(qid_node(clone.qid.path), NODE_MALI_CLONE);
    assert_eq!(qid_node(ctx.qid.path), NODE_MALI_CTXDIR);
    assert_eq!(stat_name(&ctx), ".");

    for (name, node) in [
        (b"ctl".as_slice(), NODE_MALI_CTL),
        (b"cmd".as_slice(), NODE_MALI_CMD),
        (b"blob".as_slice(), NODE_MALI_BLOB),
        (b"fence".as_slice(), NODE_MALI_FENCE),
        (b"stats".as_slice(), NODE_MALI_STATS),
    ] {
        let file = devgpu::walk(&ctx, name).expect("walk mali ctx node");
        assert_eq!(qid_node(file.qid.path), node);
        assert_eq!(qid_node(file.qid.path), node);
    }
    let mut ctx_dir = devgpu::open(&ctx, OREAD).expect("open ctx dir");
    let ctx_names = listing_names(&read_all_stream(&mut ctx_dir, 9));
    assert_eq!(ctx_names, vec!["ctl", "cmd", "blob", "fence", "stats"]);

    let display = devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display")
        .expect("walk mali/display");
    assert_eq!(qid_node(display.qid.path), NODE_MALI_DISPLAY);
    assert_eq!(stat_name(&display), "display");
    let mut display_dir = devgpu::open(&display, OREAD).expect("open display dir");
    let names = listing_names(&read_all_stream(&mut display_dir, 6));
    assert_eq!(names, vec!["mode", "edid", "present", "damage"]);

    for (name, node) in [
        (b"mode".as_slice(), NODE_MALI_DISPLAY_MODE),
        (b"edid".as_slice(), NODE_MALI_DISPLAY_EDID),
        (b"present".as_slice(), NODE_MALI_DISPLAY_PRESENT),
        (b"damage".as_slice(), NODE_MALI_DISPLAY_DAMAGE),
    ] {
        let walked = devgpu::walk(&display, name).expect("walk display node");
        assert_eq!(qid_node(walked.qid.path), node);
        let mut file = devgpu::open(&walked, ORDWR).expect("open display node");
        assert_eq!(
            devgpu::read(&mut file, &mut [0u8; 32], 0).unwrap_err(),
            "devgpu: Mali display backend not bound"
        );
        assert_eq!(
            devgpu::write(&mut file, b"1 2 3 4\n", 0).unwrap_err(),
            "devgpu: Mali display backend not bound"
        );
        devgpu::close(&file);
    }

    // Mali rendering/context operations also report the absent backend.
    let ctl = devgpu::walk(&ctx, b"ctl").expect("walk ctl");
    let mut ctl = devgpu::open(&ctl, ORDWR).expect("open ctl");
    let status = read_text(&mut ctl);
    assert!(status.contains("bound 0"), "{status}");
    let stats = devgpu::walk(&ctx, b"stats").expect("walk stats");
    let mut stats = devgpu::open(&stats, OREAD).expect("open stats");
    assert_eq!(
        devgpu::read(&mut stats, &mut [0u8; 64], 0).unwrap_err(),
        "devgpu: Mali backend not bound"
    );
    let cmd = devgpu::walk(&ctx, b"cmd").expect("walk cmd");
    let mut cmd = devgpu::open(&cmd, OWRITE).expect("open cmd");
    assert_eq!(
        devgpu::write(&mut cmd, &[1, 0, 0, 0], 0).unwrap_err(),
        "devgpu: Mali backend not bound"
    );

    devgpu::close(&clone);
    devgpu::close(&ctl);
    devgpu::close(&cmd);
    devgpu::close(&stats);
}

#[test]
fn npu_namespace_shape_and_absent_backend_errors() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    let (id, clone, ctx, _dir) = open_clone(&root, b"npu");
    assert_ne!(id, 0);
    assert_eq!(qid_node(clone.qid.path), NODE_NPU_CLONE);
    assert_eq!(qid_node(ctx.qid.path), NODE_NPU_CTXDIR);
    assert_eq!(stat_name(&ctx), ".");

    for (name, node) in [
        (b"ctl".as_slice(), NODE_NPU_CTL),
        (b"info".as_slice(), NODE_NPU_INFO),
        (b"model".as_slice(), NODE_NPU_MODEL),
        (b"tensor".as_slice(), NODE_NPU_TENSOR),
        (b"submit".as_slice(), NODE_NPU_SUBMIT),
        (b"fence".as_slice(), NODE_NPU_FENCE),
        (b"stats".as_slice(), NODE_NPU_STATS),
    ] {
        let file = devgpu::walk(&ctx, name).expect("walk npu ctx node");
        assert_eq!(qid_node(file.qid.path), node);
        let mut opened = devgpu::open(&file, ORDWR).expect("open npu ctx node");
        if matches!(node, NODE_NPU_INFO | NODE_NPU_STATS) {
            assert_eq!(
                devgpu::read(&mut opened, &mut [0u8; 64], 0).unwrap_err(),
                "devnpu: NPU backend not bound"
            );
        }
        devgpu::close(&opened);
    }
    let mut ctx_dir = devgpu::open(&ctx, OREAD).expect("open ctx dir");
    let ctx_names = listing_names(&read_all_stream(&mut ctx_dir, 8));
    assert_eq!(ctx_names, vec!["ctl", "info", "model", "tensor", "submit", "fence", "stats"]);

    let mut ctl = {
        let ctl = devgpu::walk(&ctx, b"ctl").expect("walk ctl");
        devgpu::open(&ctl, ORDWR).expect("open ctl")
    };
    let status = read_text(&mut ctl);
    assert!(status.contains("bound 0"), "{status}");
    let info = devgpu::walk(&ctx, b"info").expect("walk info");
    let mut info = devgpu::open(&info, OREAD).expect("open info");
    assert_eq!(
        devgpu::read(&mut info, &mut [0u8; 64], 0).unwrap_err(),
        "devnpu: NPU backend not bound"
    );

    devgpu::close(&clone);
    devgpu::close(&ctl);
    devgpu::close(&info);
}

#[test]
fn npu_walk_rejects_every_forbidden_endpoint() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    let npu = devgpu::walk(&root, b"npu").expect("walk npu");
    let (id, clone, ctx, _dir) = open_clone(&root, b"npu");
    let forbidden = [
        b"draw".as_slice(),
        b"render".as_slice(),
        b"present".as_slice(),
        b"scanout".as_slice(),
        b"blit".as_slice(),
        b"bind-gpu".as_slice(),
        b"mode".as_slice(),
        b"edid".as_slice(),
        b"damage".as_slice(),
        b"display".as_slice(),
        b"gpu".as_slice(),
        b"venus".as_slice(),
    ];
    for name in forbidden {
        assert!(
            devgpu::walk(&npu, name).is_err(),
            "npu/{} must not walk",
            String::from_utf8_lossy(name)
        );
        assert!(
            devgpu::walk(&ctx, name).is_err(),
            "npu/{id}/{} must not walk",
            String::from_utf8_lossy(name)
        );
    }
    // The exact npu namespace shape has no display directory.
    let npu_names = {
        let mut dir = devgpu::open(&npu, OREAD).expect("open npu dir");
        listing_names(&read_all_stream(&mut dir, 6))
    };
    assert!(npu_names.contains(&"clone".to_string()));
    for name in [
        "draw", "render", "present", "scanout", "blit", "bind-gpu", "mode", "edid", "damage",
        "display",
    ] {
        assert!(!npu_names.contains(&name.to_string()), "{name} listed in npu dir");
    }
    devgpu::close(&clone);
}

#[test]
fn npu_rejects_draw_render_present_requests_not_merely_names() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    let (id, clone, ctx, _dir) = open_clone(&root, b"npu");
    let mut ctl = devgpu::open(&devgpu::walk(&ctx, b"ctl").unwrap(), ORDWR).unwrap();
    let mut model = devgpu::open(&devgpu::walk(&ctx, b"model").unwrap(), ORDWR).unwrap();
    let mut tensor = devgpu::open(&devgpu::walk(&ctx, b"tensor").unwrap(), ORDWR).unwrap();
    let mut submit = devgpu::open(&devgpu::walk(&ctx, b"submit").unwrap(), ORDWR).unwrap();
    let mut fence = devgpu::open(&devgpu::walk(&ctx, b"fence").unwrap(), ORDWR).unwrap();

    let forbidden_verbs = [
        "draw", "render", "present", "scanout", "blit", "blit", "bind-gpu", "bind_gpu", "mode",
        "edid", "damage", "display", "DRAW", "Present",
    ];
    let mut chans = [&mut ctl, &mut model, &mut tensor, &mut submit, &mut fence];
    for chan in &mut chans {
        for verb in forbidden_verbs {
            for line in [
                format!("{verb}\n"),
                format!("{verb} 0 0 1 1\n"),
                format!("submit {verb}\n"),
                format!("create 1 4096 {verb}\n"),
            ] {
                assert_eq!(
                    devgpu::write(*chan, line.as_bytes(), 0).unwrap_err(),
                    "devnpu: NPU is compute-only",
                    "accepted forbidden request {line:?} on ctx {id}"
                );
            }
        }
    }

    // Manually constructed binary requests must fail too: raw VirtIO-GPU
    // drawing/scanout packets, a fabricated draw opcode record, NUL bytes and
    // non-UTF-8 bytes are all refused by every NPU write endpoint.
    let mut virtio_flush = Vec::new();
    virtio_flush.extend_from_slice(&devgpu::VIRTIO_GPU_CMD_RESOURCE_FLUSH.to_le_bytes());
    virtio_flush.extend_from_slice(&devgpu::ctrl_hdr(
        devgpu::VIRTIO_GPU_CMD_RESOURCE_FLUSH,
        0,
        0,
        0,
    ));
    virtio_flush.extend_from_slice(&devgpu::encode_resource_flush(
        0,
        1,
        devgpu::GpuRect::new(0, 0, 16, 16),
    ));
    let binary_requests: [Vec<u8>; 5] = [
        vec![b'D', b'R', b'A', b'W', 0x01, 0x00, 0x00, 0x00],
        vec![0u8; 24],
        devgpu::VIRTIO_GPU_CMD_SET_SCANOUT.to_le_bytes().to_vec(),
        virtio_flush,
        vec![0xff, 0xfe, 0xfd, 0xfc, 0x00],
    ];
    let mut chans = [&mut ctl, &mut model, &mut tensor, &mut submit, &mut fence];
    for chan in &mut chans {
        for request in &binary_requests {
            let err = devgpu::write(*chan, request, 0).unwrap_err();
            assert!(
                err.contains("compute-only") || err.contains("text") || err.contains("binary"),
                "unexpected error for binary request: {err}"
            );
        }
    }

    devgpu::close(&clone);
    devgpu::close(&ctl);
    devgpu::close(&model);
    devgpu::close(&tensor);
    devgpu::close(&submit);
    devgpu::close(&fence);
}

#[test]
fn context_open_refs_hold_until_last_close() {
    let _lock = lock();
    let root = devgpu::attach().expect("#G attach");
    for ns in [b"mali".as_slice(), b"npu".as_slice()] {
        let dir = devgpu::walk(&root, ns).expect("walk ns");
        let (id, clone, ctx, _) = open_clone(&root, ns);
        let ctl = devgpu::walk(&ctx, b"ctl").expect("walk ctl");
        let mut ctl = devgpu::open(&ctl, ORDWR).expect("open ctl");
        devgpu::close(&clone);
        // The ctl open still holds the context.
        let ctx_again = devgpu::walk(&dir, id.to_string().as_bytes()).expect("ctx still alive");
        assert_eq!(
            qid_node(ctx_again.qid.path),
            if ns == b"mali" { NODE_MALI_CTXDIR } else { NODE_NPU_CTXDIR }
        );
        let _ = read_text(&mut ctl);
        devgpu::close(&ctl);
        let err =
            devgpu::walk(&dir, id.to_string().as_bytes()).err().expect("closed ctx must not walk");
        assert!(
            err.contains("no such context"),
            "context {id} in {:?} survived last close: {err}",
            String::from_utf8_lossy(ns)
        );
        let _ = ctx;
    }
}
