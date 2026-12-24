//! Venus device-packet oracle: decode command streams and staged instances.
//! It verifies clear/background and upload command encoding and ordered draw
//! staging; it does not render real GPU pixels.

use r9_draw::{Color, Rectangle};
use r9_gpui::{PrimitiveKind, ScenePipelines};

use crate::support::GpuState;

#[derive(Clone, Debug, PartialEq)]
pub enum VenusPacket {
    BindBlob { object_id: u64, resource_id: u32, offset: u64, size: u64 },
    BeginCommandBuffer(u64),
    EndCommandBuffer(u64),
    BeginRendering { width: u32, height: u32, target: u32 },
    EndRendering(u64),
    SetViewport { x: f32, y: f32, width: f32, height: f32 },
    SetScissor { x: i32, y: i32, width: u32, height: u32 },
    PushConstants { layout: u64, stage_flags: u32, offset: u32, data: Vec<u8> },
    BindPipeline { pipeline: u64 },
    Draw { vertex_count: u32, instance_count: u32, first_vertex: u32, first_instance: u32 },
    CopyBufferToImage { buffer: u64, image: u64, width: u32, height: u32 },
    PipelineBarrier { src_stage: u32, dst_stage: u32 },
    QueueSubmit { queue: u64, fence: u64 },
    Other { cmd_type: u32, payload: Vec<u8> },
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_f32(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(read_u32(bytes, offset))
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

pub fn decode_venus_stream(bytes: &[u8]) -> Vec<VenusPacket> {
    let mut packets = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        assert!(
            cursor + 8 <= bytes.len(),
            "truncated Venus command header at {cursor}"
        );
        let cmd_type = read_u32(bytes, cursor);
        let payload_start = cursor + 8;
        let payload_len = match cmd_type {
            39 => {
                assert!(payload_start + 12 <= bytes.len());
                let words = read_u32(bytes, payload_start + 8) as usize;
                12 + words * 4
            }
            40 => 8,
            45 => 12,
            71 => 16,
            75 | 76 => 8,
            78 => 16,
            79 => 24,
            80 => 24,
            88 => 24,
            91 => 24,
            101 => 32,
            107 => {
                assert!(payload_start + 28 <= bytes.len());
                28 + read_u32(bytes, payload_start + 24) as usize
            }
            108 => 16,
            261 => 20,
            262 => 8,
            0x7900_0001 => 32,
            other => panic!("unknown Venus command type {other:#x} at {cursor}"),
        };
        let end = payload_start + payload_len;
        assert!(
            end <= bytes.len(),
            "truncated Venus command {cmd_type} at {cursor}: need {end}, len {}",
            bytes.len()
        );
        let payload = &bytes[payload_start..end];
        let packet = match cmd_type {
            0x7900_0001 => VenusPacket::BindBlob {
                object_id: read_u64(payload, 0),
                resource_id: read_u32(payload, 8),
                offset: read_u64(payload, 16),
                size: read_u64(payload, 24),
            },
            75 => VenusPacket::BeginCommandBuffer(read_u64(payload, 0)),
            76 => VenusPacket::EndCommandBuffer(read_u64(payload, 0)),
            261 => VenusPacket::BeginRendering {
                width: read_u32(payload, 8),
                height: read_u32(payload, 12),
                target: read_u32(payload, 16),
            },
            262 => VenusPacket::EndRendering(read_u64(payload, 0)),
            79 => VenusPacket::SetViewport {
                x: read_f32(payload, 8),
                y: read_f32(payload, 12),
                width: read_f32(payload, 16),
                height: read_f32(payload, 20),
            },
            80 => VenusPacket::SetScissor {
                x: read_i32(payload, 8),
                y: read_i32(payload, 12),
                width: read_u32(payload, 16),
                height: read_u32(payload, 20),
            },
            107 => VenusPacket::PushConstants {
                layout: read_u64(payload, 8),
                stage_flags: read_u32(payload, 16),
                offset: read_u32(payload, 20),
                data: payload[28..].to_vec(),
            },
            78 => VenusPacket::BindPipeline { pipeline: read_u64(payload, 8) },
            91 => VenusPacket::Draw {
                vertex_count: read_u32(payload, 8),
                instance_count: read_u32(payload, 12),
                first_vertex: read_u32(payload, 16),
                first_instance: read_u32(payload, 20),
            },
            101 => VenusPacket::CopyBufferToImage {
                buffer: read_u64(payload, 8),
                image: read_u64(payload, 16),
                width: read_u32(payload, 24),
                height: read_u32(payload, 28),
            },
            108 => VenusPacket::PipelineBarrier {
                src_stage: read_u32(payload, 8),
                dst_stage: read_u32(payload, 12),
            },
            71 => VenusPacket::QueueSubmit {
                queue: read_u64(payload, 0),
                fence: read_u64(payload, 8),
            },
            other => VenusPacket::Other { cmd_type: other, payload: payload.to_vec() },
        };
        packets.push(packet);
        cursor = end;
    }
    assert_eq!(cursor, bytes.len());
    packets
}

fn pipeline_kind(pipeline: u64) -> Option<PrimitiveKind> {
    let defaults = ScenePipelines::default();
    if pipeline == defaults.quad {
        Some(PrimitiveKind::Quad)
    } else if pipeline == defaults.shadow {
        Some(PrimitiveKind::Shadow)
    } else if pipeline == defaults.monochrome_sprite {
        Some(PrimitiveKind::MonochromeSprite)
    } else if pipeline == defaults.polychrome_sprite {
        Some(PrimitiveKind::PolychromeSprite)
    } else if pipeline == defaults.underline {
        Some(PrimitiveKind::Underline)
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VenusDraw {
    pub kind: PrimitiveKind,
    pub pipeline: u64,
    pub instances: u32,
    pub byte_offset: u32,
    pub bounds: Option<Rectangle>,
    pub clip: Option<Rectangle>,
    pub background_color: Option<Color>,
}

fn decode_rect(staging: &[u8], offset: usize) -> Option<Rectangle> {
    if offset + 16 > staging.len() {
        return None;
    }
    Some(Rectangle::from_coords(
        read_i32(staging, offset),
        read_i32(staging, offset + 4),
        read_i32(staging, offset + 8),
        read_i32(staging, offset + 12),
    ))
}

fn color_from_f32(staging: &[u8], offset: usize) -> Option<Color> {
    if offset + 16 > staging.len() {
        return None;
    }
    let channel = |index: usize| -> u8 {
        (read_f32(staging, offset + index * 4) * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Some(Color::rgba(channel(0), channel(1), channel(2), channel(3)))
}

/// Decode the ordered Venus draw stream from its command stream, reading each
/// draw's first staged instance for bounds, clip, and quad background colour.
pub fn venus_draw_stream(packets: &[VenusPacket], staging: &[u8]) -> Vec<VenusDraw> {
    let mut draws = Vec::new();
    let mut pipeline = 0u64;
    let mut byte_offset = 0u32;
    for packet in packets {
        match packet {
            VenusPacket::PushConstants { data, .. } => {
                if data.len() >= 12 {
                    byte_offset = read_u32(data, 8);
                }
            }
            VenusPacket::BindPipeline { pipeline: value } => pipeline = *value,
            VenusPacket::Draw { instance_count, .. } => {
                let Some(kind) = pipeline_kind(pipeline) else { continue };
                let instance_size = match kind {
                    PrimitiveKind::Quad => 96usize,
                    PrimitiveKind::Shadow
                    | PrimitiveKind::MonochromeSprite
                    | PrimitiveKind::PolychromeSprite
                    | PrimitiveKind::Underline => 64usize,
                };
                for instance_index in 0..*instance_count as usize {
                    let off = byte_offset as usize + instance_index * instance_size;
                    let bounds = decode_rect(staging, off);
                    let clip = decode_rect(staging, off + 16);
                    let background_color = if kind == PrimitiveKind::Quad {
                        color_from_f32(staging, off + 32)
                    } else {
                        None
                    };
                    draws.push(VenusDraw {
                        kind,
                        pipeline,
                        instances: *instance_count,
                        byte_offset: off as u32,
                        bounds,
                        clip,
                        background_color,
                    });
                }
            }
            _ => {}
        }
    }
    draws
}

pub fn copy_buffer_to_image_count(packets: &[VenusPacket]) -> usize {
    packets
        .iter()
        .filter(|packet| matches!(packet, VenusPacket::CopyBufferToImage { .. }))
        .count()
}

pub fn color_f32_bytes(color: Color) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    for value in [color.r(), color.g(), color.b(), color.a()] {
        out.extend_from_slice(&(f32::from(value) / 255.0).to_bits().to_le_bytes());
    }
    out
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

fn covers(bounds: Rectangle, screen: Rectangle) -> bool {
    bounds.min.x <= screen.min.x
        && bounds.min.y <= screen.min.y
        && bounds.max.x >= screen.max.x
        && bounds.max.y >= screen.max.y
}

/// Whether a Venus frame encodes `Scene.background` as a full-target background
/// draw or as a clear/background colour payload on a draw/copy operation.
pub fn frame_encodes_background(
    packets: &[VenusPacket],
    command_bytes: &[u8],
    staging: &[u8],
    scene_bounds: Rectangle,
    background: Color,
) -> bool {
    let draws = venus_draw_stream(packets, staging);
    for draw in &draws {
        if draw.kind == PrimitiveKind::Quad
            && let (Some(bounds), Some(color)) = (draw.bounds, draw.background_color)
            && covers(bounds, scene_bounds)
            && color == background
        {
            return true;
        }
    }
    let f32_pattern = color_f32_bytes(background);
    let packed = [background.r(), background.g(), background.b(), background.a()];
    let encoded = contains_subslice(command_bytes, &f32_pattern)
        || contains_subslice(staging, &f32_pattern)
        || contains_subslice(staging, &packed);
    let has_draw_or_copy = packets.iter().any(|packet| {
        matches!(packet, VenusPacket::Draw { .. } | VenusPacket::CopyBufferToImage { .. })
    });
    encoded && has_draw_or_copy
}

pub fn last_staging_bytes(state: &GpuState) -> Vec<u8> {
    state.detached_segments.last().cloned().unwrap_or_default()
}
