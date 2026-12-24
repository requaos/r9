//! Host tests for the Valhall v10 descriptor and CSF command-stream encoder.

use super::mali_csf::{
    cs_error_barrier, cs_run_fullscreen, cs_sync_add64, cs_wait, CS_OP_ERROR_BARRIER,
    CS_OP_RUN_FULLSCREEN, CS_OP_SYNC_ADD64, CS_OP_WAIT,
};
use super::mali_shader::*;

fn tex() -> AtlasTexture {
    AtlasTexture::new(
        0x1000_0000,
        512,
        512,
        512 * 4,
        VALHALL_PIXEL_FORMAT_RGBA8,
        valhall_swizzle(VALHALL_CHANNEL_R, VALHALL_CHANNEL_G, VALHALL_CHANNEL_B, VALHALL_CHANNEL_A),
        1,
    )
    .expect("texture")
}

#[test]
fn descriptor_sizes_and_no_foreign_command_encoding() {
    assert_eq!(VALHALL_SCISSOR_WORDS, 2);
    assert_eq!(VALHALL_BLEND_WORDS, 4);
    assert_eq!(VALHALL_TEXTURE_WORDS, 8);
    assert_eq!(VALHALL_SAMPLER_WORDS, 8);
    assert_eq!(VALHALL_PLANE_WORDS, 8);
    assert_eq!(VALHALL_RT_WORDS, 16);
    assert_eq!(VALHALL_FB_WORDS, 16);
    assert_eq!(VALHALL_DESCRIPTOR_ALIGN, 64);
    assert_eq!(valhall_swizzle(0, 1, 2, 3), 0x688);
    let shader_src = include_str!("mali_shader.rs").to_ascii_lowercase();
    let csf_src = include_str!("mali_csf.rs").to_ascii_lowercase();
    for forbidden in ["v3d", "qpu", "bcl", "rcl", "venus", "virtio", "capset"] {
        assert!(!shader_src.contains(forbidden), "shader source contains {forbidden}");
        assert!(!csf_src.contains(forbidden), "csf source contains {forbidden}");
    }
}

#[test]
fn scissor_clipping_and_encoding() {
    let bounds = ValhallRect::new(0, 0, 1280, 720);
    let s = scissor_for_rect(ValhallRect::new(10, 20, 100, 40), bounds).expect("inside");
    assert_eq!(s.min_x, 10);
    assert_eq!(s.min_y, 20);
    assert_eq!(s.max_x, 110);
    assert_eq!(s.max_y, 60);
    let words = encode_scissor(s);
    assert_eq!(words[0], 10 | (20 << 16));
    assert_eq!(words[1], 110 | (60 << 16));
    assert_eq!((words[0] >> 16) & 0xffff, 20);
    assert_eq!(words[1] & 0xffff, 110);

    let clipped = scissor_for_rect(ValhallRect::new(1250, 700, 100, 100), bounds).expect("clipped");
    assert_eq!(clipped.min_x, 1250);
    assert_eq!(clipped.max_x, 1280);
    assert_eq!(clipped.min_y, 700);
    assert_eq!(clipped.max_y, 720);
    assert_eq!(scissor_for_rect(ValhallRect::new(1280, 0, 10, 10), bounds), None);
    assert_eq!(scissor_for_rect(ValhallRect::new(u32::MAX - 4, 0, 100, 10), bounds), None);
    assert_eq!(scissor_for_rect(ValhallRect::new(0, 0, 0, 10), bounds), None);
    assert_eq!(scissor_for_rect(ValhallRect::new(0, 0, 10, 10), ValhallRect::new(0, 0, 20000, 10)), None);
}

fn function_bits(a: u32, neg_a: bool, b: u32, neg_b: bool, c: u32, invert_c: bool) -> u32 {
    (a & 0x3)
        | ((neg_a as u32) << 3)
        | ((b & 0x3) << 4)
        | ((neg_b as u32) << 7)
        | ((c & 0x7) << 8)
        | ((invert_c as u32) << 11)
}

#[test]
fn blend_equations_and_state_bits() {
    let opaque = encode_blend(ValhallBlendState::opaque());
    assert_eq!(opaque[0] & (1 << 9), 0, "opaque blend must disable blending");
    let replace = function_bits(2, false, 2, false, 1, false);
    assert_eq!(opaque[1] & 0xfff, replace);
    assert_eq!((opaque[1] >> 12) & 0xfff, replace);
    assert_eq!((opaque[1] >> 28) & 0xf, 0xf);
    assert_eq!(opaque[2] & 0x3, 2, "fixed-function internal blend");
    assert_eq!(opaque[3] & !0x3f_ffff, 0);

    let mut state = ValhallBlendState::src_alpha();
    state.constant = 0x1234;
    state.color_mask = 0b1010;
    state.srgb = true;
    state.alpha_to_one = true;
    let alpha = encode_blend(state);
    assert_ne!(alpha[0] & (1 << 9), 0);
    assert_ne!(alpha[0] & (1 << 8), 0);
    assert_ne!(alpha[0] & (1 << 10), 0);
    assert_eq!((alpha[0] >> 16) & 0xffff, 0x1234);
    assert_eq!((alpha[1] >> 28) & 0xf, 0b1010);
    let src_alpha = function_bits(3, false, 0, false, 5, false);
    assert_eq!(alpha[1] & 0xfff, src_alpha);
    assert_eq!((alpha[1] >> 12) & 0xfff, src_alpha);
    assert_eq!(alpha[2] & 0x3, 2);
    assert_eq!((alpha[2] >> 3) & 0x3, 3, "4 components encoded minus one");
    assert_eq!(alpha[3] & 0x3f_ffff, VALHALL_PIXEL_FORMAT_RGBA8);

    let premul = encode_blend(ValhallBlendState::premultiplied());
    let p_fn = function_bits(2, false, 3, false, 5, true);
    assert_eq!(premul[1] & 0xfff, p_fn);
    assert_eq!((premul[1] >> 12) & 0xfff, p_fn);
    assert_ne!(premul[1] & (1 << 11), 0);

    let add = encode_blend(ValhallBlendState::additive());
    let add_fn = function_bits(3, false, 2, false, 5, false);
    assert_eq!(add[1] & 0xfff, add_fn);
    assert_eq!((add[1] >> 12) & 0xfff, add_fn);
}

#[test]
fn atlas_texture_plane_sampler_and_uv_encoding() {
    let atlas = tex();
    let td = atlas.texture_descriptor().expect("texture descriptor");
    assert_eq!(td.len(), VALHALL_TEXTURE_WORDS);
    assert_eq!(td[0] & 0xf, 2, "descriptor type Texture");
    assert_eq!((td[0] >> 4) & 0x7, 2, "2D texture");
    assert_eq!((td[0] >> 9) & 1, 1, "normalized coordinates");
    assert_eq!((td[0] >> 10) & 0x3f_ffff, VALHALL_PIXEL_FORMAT_RGBA8);
    assert_eq!(td[0] & !0xffff_ffff, 0);
    assert_eq!(td[1] & 0xffff, 511);
    assert_eq!((td[1] >> 16) & 0xffff, 511);
    assert_eq!(td[2] & 0xfff, 0x688);
    assert_eq!((td[2] >> 16) & 0x1f, 0, "one mip level encoded minus one");
    assert_eq!(td[3], 0);
    assert_eq!(td[4] as u64 | ((td[5] as u64) << 32), 0x1000_0000);
    assert_eq!(td[6], 0);
    assert_eq!(td[7], 0);

    let pd = atlas.plane_descriptor().expect("plane descriptor");
    assert_eq!(pd.len(), VALHALL_PLANE_WORDS);
    assert_eq!(pd[0] & 0xf, 10, "descriptor type Plane");
    assert_eq!((pd[0] >> 4) & 0xf, 1, "generic plane");
    assert_eq!((pd[0] >> 8) & 0xf, 2, "linear clump ordering");
    assert_eq!((pd[0] >> 24) & 0xff, 2, "RAW32 clump format");
    assert_eq!(pd[1], 512 * 4 * 512);
    assert_eq!(pd[2] as u64 | ((pd[3] as u64) << 32), 0x1000_0000);
    assert_eq!(pd[4], 512 * 4);
    assert_eq!(pd[5], 0);
    assert_eq!(pd[6], 512 * 4 * 512);
    assert_eq!(pd[7] & 0xffff, 511);
    assert_eq!((pd[7] >> 16) & 0xffff, 511);

    let sampler = encode_sampler(AtlasSampler::clamp_edge());
    assert_eq!(sampler.len(), VALHALL_SAMPLER_WORDS);
    assert_eq!(sampler[0] & 0xf, 1, "descriptor type Sampler");
    assert_eq!((sampler[0] >> 8) & 0xf, 9);
    assert_eq!((sampler[0] >> 12) & 0xf, 9);
    assert_eq!((sampler[0] >> 16) & 0xf, 9);
    assert_eq!((sampler[0] >> 21) & 1, 1);
    assert_eq!((sampler[0] >> 25) & 1, 1);
    assert_eq!((sampler[0] >> 27) & 1, 0);
    assert_eq!((sampler[0] >> 28) & 1, 0);
    assert_eq!(sampler[1], 0);
    assert_eq!(sampler[2], 0);
    assert!(sampler[3..].iter().all(|&w| w == 0));

    let mut nearest = AtlasSampler::clamp_edge();
    nearest.minify_nearest = true;
    nearest.magnify_nearest = true;
    let ns = encode_sampler(nearest);
    assert_ne!(ns[0] & (1 << 27), 0);
    assert_ne!(ns[0] & (1 << 28), 0);

    assert_eq!(atlas.uv_for(AtlasRegion { x: 0, y: 0, width: 512, height: 512 }).unwrap(), AtlasUv { u0: 0, v0: 0, u1: 65535, v1: 65535 });
    let uv = atlas.uv_for(AtlasRegion { x: 100, y: 50, width: 64, height: 32 }).unwrap();
    assert!(uv.u0 > 0 && uv.u1 > uv.u0 && uv.u1 <= 65535);
    assert!(uv.v0 > 0 && uv.v1 > uv.v0 && uv.v1 <= 65535);
    assert_eq!(atlas.uv_for(AtlasRegion { x: 500, y: 0, width: 20, height: 10 }), Err(ERR_SHADER_ATLAS));
    assert_eq!(atlas.uv_for(AtlasRegion { x: 0, y: 0, width: 0, height: 10 }), Err(ERR_SHADER_ATLAS));
    assert_eq!(atlas.uv_for(AtlasRegion { x: 0, y: 0, width: 600, height: 10 }), Err(ERR_SHADER_ATLAS));

    assert!(AtlasTexture::new(0x1000_0000, 0, 512, 2048, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 1).is_err());
    assert!(AtlasTexture::new(0x1000_0001, 512, 512, 2048, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 1).is_err());
    assert!(AtlasTexture::new(0x1000_0000, 512, 512, 512, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 1).is_err());
    assert!(AtlasTexture::new(0x1000_0000, 512, 512, 2048, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 0).is_err());
    assert!(AtlasTexture::new(0x1000_0000, 512, 512, 2048, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 17).is_err());
    assert!(AtlasTexture::new(0x1000_0000, 20000, 512, 20000 * 4, VALHALL_PIXEL_FORMAT_RGBA8, 0x688, 1).is_err());
}

#[test]
fn framebuffer_and_render_target_encodings() {
    let params = FramebufferParams::new(1280, 720, 1).expect("fb");
    let fb = encode_framebuffer(params).expect("fb encoding");
    assert_eq!(fb.len(), VALHALL_FB_WORDS);
    assert_eq!(fb[8] & 0xffff, 1279);
    assert_eq!((fb[8] >> 16) & 0xffff, 719);
    assert_eq!(fb[9] & 0xffff, 0);
    assert_eq!((fb[9] >> 16) & 0xffff, 0);
    assert_eq!(fb[10] & 0xffff, 1280);
    assert_eq!((fb[10] >> 16) & 0xffff, 720);
    assert_eq!((fb[11] >> 19) & 0xf, 0, "one render target minus one");
    assert_eq!(fb[11] & 0x3, 0);
    assert_eq!(fb[0], 0);
    assert_eq!(fb[1], 0);
    assert_eq!(fb[14], 0);
    assert_eq!(fb[15], 0);

    let mut clipped = params;
    clipped.bounds = ValhallRect::new(0, 0, 640, 360);
    let fb2 = encode_framebuffer(clipped).unwrap();
    assert_eq!(fb2[9] & 0xffff, 0);
    assert_eq!(fb2[10] & 0xffff, 640);
    assert_eq!((fb2[10] >> 16) & 0xffff, 360);

    assert!(FramebufferParams::new(0, 720, 1).is_err());
    assert!(FramebufferParams::new(1280, 0, 1).is_err());
    assert!(FramebufferParams::new(20000, 720, 1).is_err());
    assert!(FramebufferParams::new(1280, 720, 0).is_err());
    assert!(FramebufferParams::new(1280, 720, 9).is_err());
    let mut bad_bounds = params;
    bad_bounds.bounds = ValhallRect::new(0, 0, 1281, 720);
    assert!(encode_framebuffer(bad_bounds).is_err());
    let mut bad_bounds2 = params;
    bad_bounds2.bounds = ValhallRect::new(0, 0, 0, 720);
    assert!(encode_framebuffer(bad_bounds2).is_err());

    let rt = RenderTargetDescriptor {
        base_gpu_va: 0x2000_0000,
        row_stride: 1280 * 4,
        height: 720,
        clear: [0x0011_2233, 0, 0, 0],
    };
    let words = encode_rgb_render_target(&rt).expect("rt");
    assert_eq!(words.len(), VALHALL_RT_WORDS);
    assert_eq!((words[0] >> 26) & 0x3f, VALHALL_INTERNAL_FORMAT_RGBA8);
    assert_eq!((words[1] >> 3) & 0x1f, VALHALL_WRITEBACK_FORMAT_RGBA8);
    assert_eq!((words[1] >> 8) & 0xf, VALHALL_BLOCK_FORMAT_LINEAR);
    assert_eq!((words[1] >> 16) & 0xfff, 0x688);
    assert_eq!(words[1] & 1, 1, "write enable");
    assert_eq!(words[8], 0x2000_0000);
    assert_eq!(words[9], 0);
    assert_eq!(words[10], 1280 * 4);
    assert_eq!(words[11], 1280 * 4 * 720);
    assert_eq!(words[12], 0x0011_2233);
    assert_eq!(words[13], 0);
    assert_eq!(words[14], 0);
    assert_eq!(words[15], 0);
    assert!(words[2..8].iter().all(|&w| w == 0));

    let bad_rt = RenderTargetDescriptor { base_gpu_va: 0x2000_0001, ..rt };
    assert!(encode_rgb_render_target(&bad_rt).is_err());
    let bad_stride = RenderTargetDescriptor { row_stride: 1280 * 4 + 1, ..rt };
    assert!(encode_rgb_render_target(&bad_stride).is_err());
    let zero_height = RenderTargetDescriptor { height: 0, ..rt };
    assert!(encode_rgb_render_target(&zero_height).is_err());
}

#[test]
fn csf_command_stream_encodes_valhall_instructions() {
    let mut stream = CsfCommandStream::new();
    assert!(stream.is_empty());
    stream.emit_run_fullscreen(3, 0).unwrap();
    stream.emit_wait(0xff);
    stream.emit_sync_add64(0, true, 0, 4, 2, 0);
    stream.emit_error_barrier();
    let words = stream.words();
    assert_eq!(words.len(), 4);
    assert_eq!(words[0], cs_run_fullscreen(3, 0, false));
    assert_eq!(words[0] >> 56, CS_OP_RUN_FULLSCREEN as u64);
    assert_eq!((words[0] >> 40) & 0xff, 3);
    assert_eq!(words[1], cs_wait(0xff, false));
    assert_eq!(words[1] >> 56, CS_OP_WAIT as u64);
    assert_eq!(words[2], cs_sync_add64(0, true, 0, 4, 2, 0));
    assert_eq!(words[2] >> 56, CS_OP_SYNC_ADD64 as u64);
    assert_eq!(words[3], cs_error_barrier());
    assert_eq!(words[3] >> 56, CS_OP_ERROR_BARRIER as u64);
}

#[test]
fn presenter_encodes_solid_shadow_and_atlas_quads_with_clipping() {
    let atlas = tex();
    let pipeline = PresentPipeline {
        width: 1280,
        height: 720,
        target_base_gpu_va: 0x2000_0000,
        target_stride: 1280 * 4,
        clear: [0x0000_0000, 0, 0, 0],
        atlas,
    };
    let ops = [
        PresentOp::SolidFill { rect: ValhallRect::new(0, 0, 1280, 720), color: 0x1020_3040 },
        PresentOp::Shadow { rect: ValhallRect::new(100, 100, 200, 80), color: 0x0000_0080, spread: 8 },
        PresentOp::AtlasQuad {
            rect: ValhallRect::new(1250, 10, 100, 40),
            region: AtlasRegion { x: 10, y: 20, width: 32, height: 16 },
            tint: 0xffff_ffff,
        },
        PresentOp::SolidFill { rect: ValhallRect::new(2000, 0, 100, 100), color: 0xffff_ffff },
    ];
    let frame = encode_presenter_frame(&pipeline, &ops).expect("frame");
    assert_eq!(frame.draws.len(), 3, "offscreen draw clipped away");
    assert_eq!(frame.fb, encode_framebuffer(FramebufferParams::new(1280, 720, 1).unwrap()).unwrap());
    assert_eq!(frame.rt[8], 0x2000_0000);
    assert_eq!(frame.texture[0] & 0xf, 2);
    assert_eq!(frame.plane[0] & 0xf, 10);
    assert_eq!(frame.sampler[0] & 0xf, 1);
    assert_eq!(frame.blend_opaque, encode_blend(ValhallBlendState::opaque()));
    assert_eq!(frame.blend_alpha, encode_blend(ValhallBlendState::src_alpha()));

    let solid = &frame.draws[0];
    assert_eq!(solid.kind, PresentDrawKind::SolidFill);
    assert_eq!(solid.blend, encode_blend(ValhallBlendState::opaque()));
    assert_eq!(solid.uv, None);
    assert_eq!(solid.dcd_index, 0);
    assert_eq!(solid.scissor, encode_scissor(ValhallScissor { min_x: 0, min_y: 0, max_x: 1280, max_y: 720 }));

    let shadow = &frame.draws[1];
    assert_eq!(shadow.kind, PresentDrawKind::Shadow);
    assert_eq!(shadow.blend, encode_blend(ValhallBlendState::src_alpha()));
    assert_eq!(shadow.scissor, encode_scissor(ValhallScissor { min_x: 92, min_y: 92, max_x: 308, max_y: 188 }));

    let quad = &frame.draws[2];
    assert_eq!(quad.kind, PresentDrawKind::AtlasQuad);
    assert_eq!(quad.blend, encode_blend(ValhallBlendState::src_alpha()));
    assert_eq!(quad.dcd_index, 2);
    let sc = quad.scissor;
    assert_eq!(sc[1] & 0xffff, 1280, "quad clipped to framebuffer right edge");
    assert_eq!(sc[0] & 0xffff, 1250);
    let uv = quad.uv.expect("atlas uv");
    assert_eq!(uv, atlas.uv_for(AtlasRegion { x: 10, y: 20, width: 32, height: 16 }).unwrap());

    assert_eq!(frame.stream.len_words(), 4);
    assert_eq!(frame.stream.words()[0], cs_run_fullscreen(0, 0, false));
    assert_eq!(frame.stream.words()[1], cs_run_fullscreen(1, 0, false));
    assert_eq!(frame.stream.words()[2], cs_run_fullscreen(2, 0, false));
    assert_eq!(frame.stream.words()[3], cs_error_barrier());
    assert!(frame.stream.words().iter().all(|w| {
        let op = w >> 56;
        op == CS_OP_RUN_FULLSCREEN as u64 || op == CS_OP_ERROR_BARRIER as u64
    }));

    let mut bad_region = pipeline;
    let bad_ops = [PresentOp::AtlasQuad {
        rect: ValhallRect::new(0, 0, 10, 10),
        region: AtlasRegion { x: 500, y: 0, width: 32, height: 16 },
        tint: 0,
    }];
    assert!(encode_presenter_frame(&bad_region, &bad_ops).is_err());
    bad_region.width = 0;
    assert!(encode_presenter_frame(&bad_region, &ops).is_err());

    let many = vec![PresentOp::SolidFill { rect: ValhallRect::new(0, 0, 1, 1), color: 0 }];
    let mut too_many = Vec::new();
    for _ in 0..=MAX_PRESENTER_DRAWS {
        too_many.push(many[0]);
    }
    assert_eq!(encode_presenter_frame(&pipeline, &too_many), Err(ERR_SHADER_DRAW_LIMIT));
}
