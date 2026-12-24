//! Mali device-packet oracle: decode a submitted neutral `MaliJob` and execute
//! its clear header and draw commands into pixels or an ordered draw stream.
//! This models the device packet contract, not physical Mali hardware.

use r9_draw::{Color, Rectangle};
use r9_gpui::mali::pipeline::{MALI_TEXTURE_MONO, MALI_TEXTURE_POLY, MaliJob, MaliPipelineKind};

use crate::full_scene_oracle::{Framebuffer, OracleKind, blend_rgba, clip_rect, coverage_alpha};
use crate::mali_support::{JobCmd, JobHeader, MockMaliState, decode_job};

const MALI_ATLAS_DIM: u32 = 1024;

/// One decoded Mali draw command with the state active at the draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaliDraw {
    pub kind: OracleKind,
    pub pipeline: u32,
    pub scissor: Rectangle,
    pub rect: Rectangle,
    pub color: Option<Color>,
    pub texture_kind: Option<u32>,
    pub blend_enabled: bool,
}

fn unpack_color(word: u32) -> [u8; 4] {
    [
        word as u8,
        (word >> 8) as u8,
        (word >> 16) as u8,
        (word >> 24) as u8,
    ]
}

fn color_from_word(word: u32) -> Color {
    let [r, g, b, a] = unpack_color(word);
    Color::rgba(r, g, b, a)
}

fn pipeline_kind(pipeline: u32) -> OracleKind {
    match pipeline {
        value if value == MaliPipelineKind::Solid as u32 => OracleKind::Quad,
        value if value == MaliPipelineKind::Shadow as u32 => OracleKind::Shadow,
        value if value == MaliPipelineKind::MonoTextured as u32 => OracleKind::Mono,
        value if value == MaliPipelineKind::PolyTextured as u32 => OracleKind::Poly,
        value if value == MaliPipelineKind::Underline as u32 => OracleKind::Underline,
        other => panic!("unknown Mali pipeline {other}"),
    }
}

fn rect_from_words(x: u32, y: u32, w: u32, h: u32) -> Rectangle {
    Rectangle::from_coords(x as i32, y as i32, (x + w) as i32, (y + h) as i32)
}

#[derive(Copy, Clone)]
enum BlendMode {
    Opaque,
    SourceOver,
}

struct MaliDecodeState {
    scissor: Rectangle,
    pipeline: u32,
    blend: BlendMode,
}

fn write_pixel(dst: &mut [u8; 4], src: [u8; 4], blend: BlendMode) {
    match blend {
        BlendMode::Opaque => *dst = src,
        BlendMode::SourceOver => blend_rgba(dst, src),
    }
}

/// Execute a decoded `MaliJob` into a complete framebuffer: header clear, then
/// commands in order honoring the active scissor and blend state.
pub fn render_mali_job(state: &MockMaliState, job: &MaliJob) -> Framebuffer {
    let (header, commands) = decode_job(job);
    let background = unpack_color(header.background);
    let mut fb = Framebuffer::new(header.width, header.height, background);
    let screen = fb.screen_rect();
    let mono_atlas = state.mem.get(&header.mono_atlas).map(Vec::as_slice).unwrap_or(&[]);
    let poly_atlas = state.mem.get(&header.poly_atlas).map(Vec::as_slice).unwrap_or(&[]);
    let mut current = MaliDecodeState {
        scissor: Rectangle::from_coords(0, 0, header.width as i32, header.height as i32),
        pipeline: MaliPipelineKind::Solid as u32,
        blend: BlendMode::Opaque,
    };
    for command in &commands {
        match command {
            JobCmd::End => break,
            JobCmd::SetPipeline(pipeline) => current.pipeline = *pipeline,
            JobCmd::SetScissor(x, y, w, h) => {
                current.scissor = rect_from_words(*x, *y, *w, *h);
            }
            JobCmd::SetBlend(enabled, src_color, dst_color, _, _) => {
                current.blend = if !*enabled
                    || (*src_color == 1 && *dst_color == 0)
                {
                    BlendMode::Opaque
                } else {
                    BlendMode::SourceOver
                };
            }
            JobCmd::DrawSolid { x, y, w, h, color, .. } => {
                let rect = rect_from_words(*x, *y, *w, *h);
                let Some(clip) = rect.intersect(current.scissor).and_then(|r| r.intersect(screen))
                else {
                    continue;
                };
                let src = unpack_color(*color);
                for py in clip.min.y..clip.max.y {
                    for px in clip.min.x..clip.max.x {
                        let mut dst = fb.pixel(px, py);
                        write_pixel(&mut dst, src, current.blend);
                        fb.set_pixel(px, py, dst);
                    }
                }
            }
            JobCmd::DrawTextured {
                kind,
                x,
                y,
                w,
                h,
                tile,
                tint,
                ..
            } => {
                let rect = rect_from_words(*x, *y, *w, *h);
                let Some(clip) = rect.intersect(current.scissor).and_then(|r| r.intersect(screen))
                else {
                    continue;
                };
                let tint = unpack_color(*tint);
                let [tx, ty, tw, th] = *tile;
                if *w == 0 || *h == 0 || tw == 0 || th == 0 {
                    continue;
                }
                for py in clip.min.y..clip.max.y {
                    for px in clip.min.x..clip.max.x {
                        let rel_x = (px as u32).saturating_sub(*x);
                        let rel_y = (py as u32).saturating_sub(*y);
                        let u = rel_x.saturating_mul(tw) / *w;
                        let v = rel_y.saturating_mul(th) / *h;
                        let sx = tx.saturating_add(u);
                        let sy = ty.saturating_add(v);
                        if sx >= MALI_ATLAS_DIM || sy >= MALI_ATLAS_DIM {
                            continue;
                        }
                        let sample = match *kind {
                            MALI_TEXTURE_MONO => {
                                let index = (sy * MALI_ATLAS_DIM + sx) as usize;
                                let coverage = mono_atlas.get(index).copied().unwrap_or(0);
                                let alpha = coverage_alpha(tint[3], coverage);
                                if alpha == 0 {
                                    continue;
                                }
                                [tint[0], tint[1], tint[2], alpha]
                            }
                            MALI_TEXTURE_POLY => {
                                let off = ((sy * MALI_ATLAS_DIM + sx) * 4) as usize;
                                let Some(texel) = poly_atlas.get(off..off + 4) else { continue };
                                let alpha = coverage_alpha(tint[3], texel[3]);
                                if alpha == 0 {
                                    continue;
                                }
                                let channel = |index: usize| -> u8 {
                                    ((u32::from(texel[index]) * u32::from(tint[index]) + 127)
                                        / 255) as u8
                                };
                                [channel(0), channel(1), channel(2), alpha]
                            }
                            _ => panic!("unknown Mali texture selector {kind}"),
                        };
                        let mut dst = fb.pixel(px, py);
                        write_pixel(&mut dst, sample, current.blend);
                        fb.set_pixel(px, py, dst);
                    }
                }
            }
        }
    }
    fb
}

pub fn render_mali_last_submit(state: &MockMaliState) -> Framebuffer {
    let submit = state.submits.last().expect("Mali presenter submitted no job");
    render_mali_job(state, &submit.job)
}

/// Decode the last submitted Mali job into an ordered draw stream.
pub fn mali_draw_stream(state: &MockMaliState) -> (JobHeader, Vec<MaliDraw>) {
    let submit = state.submits.last().expect("Mali presenter submitted no job");
    let (header, commands) = decode_job(&submit.job);
    let mut draws = Vec::new();
    let mut pipeline = MaliPipelineKind::Solid as u32;
    let mut scissor = Rectangle::from_coords(0, 0, header.width as i32, header.height as i32);
    let mut blend_enabled = false;
    for command in &commands {
        match command {
            JobCmd::End => break,
            JobCmd::SetPipeline(value) => pipeline = *value,
            JobCmd::SetScissor(x, y, w, h) => scissor = rect_from_words(*x, *y, *w, *h),
            JobCmd::SetBlend(enabled, ..) => blend_enabled = *enabled,
            JobCmd::DrawSolid { x, y, w, h, color, .. } => {
                draws.push(MaliDraw {
                    kind: pipeline_kind(pipeline),
                    pipeline,
                    scissor: intersect_scissor(scissor, &header),
                    rect: rect_from_words(*x, *y, *w, *h),
                    color: Some(color_from_word(*color)),
                    texture_kind: None,
                    blend_enabled,
                });
            }
            JobCmd::DrawTextured { kind, x, y, w, h, tint, .. } => {
                draws.push(MaliDraw {
                    kind: pipeline_kind(pipeline),
                    pipeline,
                    scissor: intersect_scissor(scissor, &header),
                    rect: rect_from_words(*x, *y, *w, *h),
                    color: Some(color_from_word(*tint)),
                    texture_kind: Some(*kind),
                    blend_enabled,
                });
            }
        }
    }
    (header, draws)
}

fn intersect_scissor(scissor: Rectangle, header: &JobHeader) -> Rectangle {
    let screen = Rectangle::from_coords(0, 0, header.width as i32, header.height as i32);
    let Some(clip) = clip_rect(scissor, screen, screen) else { return Rectangle::default() };
    clip
}
