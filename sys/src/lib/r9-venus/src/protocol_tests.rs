//! The protocol against the host's own decoders.
//!
//! `target/gates/gpu/14-02-T7/oracle/oracle` is built from the virglrenderer
//! source the host compiled (1.3.0): its `decode` runs the host's
//! `vn_decode_vkXxx_args_temp` over a stream, command by command, with the
//! host's object table — an id that is not live, a word too many or too few,
//! a `pNext` struct the host does not know, each fatal — and its `replies`
//! writes the stream the host's `vn_encode_vkXxx_reply` writes when every
//! command succeeds.  A test that finds the oracle runs GFX-05's whole
//! stream through both and reads the replies back; without it, that test
//! says so and the others hold the reader to the layouts themselves.

use alloc::vec;
use alloc::vec::Vec;
use std::path::PathBuf;
use std::process::Command;

use super::protocol::*;

/// Where the oracle is: the variable, else the tree it is built in.
fn oracle() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("R9_VENUS_ORACLE") {
        // Named, it must be there: a mistyped name may not pass for a run.
        let path = PathBuf::from(path);
        assert!(path.is_file(), "R9_VENUS_ORACLE names no file: {}", path.display());
        return Some(path);
    }
    let path = PathBuf::from("../../../target/gates/gpu/14-02-T7/oracle/oracle");
    path.is_file().then_some(path)
}

/// The object ids, as the program numbers them.
#[derive(Clone, Copy)]
struct Ids {
    instance: u64,
    physical_device: u64,
    device: u64,
    queue: u64,
    buffer: u64,
    memory: u64,
    image: u64,
    image_memory: u64,
    view: u64,
    vertex: u64,
    fragment: u64,
    layout: u64,
    pipeline: u64,
    pool: u64,
    command_buffer: u64,
    fence: u64,
}

impl Ids {
    const fn new() -> Self {
        Ids {
            instance: 1,
            physical_device: 2,
            device: 3,
            queue: 4,
            buffer: 5,
            memory: 6,
            image: 7,
            image_memory: 8,
            view: 9,
            vertex: 10,
            fragment: 11,
            layout: 12,
            pipeline: 13,
            pool: 14,
            command_buffer: 15,
            fence: 16,
        }
    }
}

/// SPIR-V words that stand for a shader in the stream's shape: the magic
/// and a few more.
const SHADER: [u32; 5] = [0x0723_0203, 0x0001_0000, 0x11, 0, 0];

const WIDTH: u32 = 128;
const HEIGHT: u32 = 128;
const BYTES: u64 = WIDTH as u64 * HEIGHT as u64 * 4;

/// The commands before the device's objects need the device: the reply
/// stream, the instance, its physical device and the memory types.
fn batch_one(cs: &mut Cs, ids: &Ids) -> Result<(), ProtocolError> {
    cs.set_reply_stream(2, 0, 64 * 1024);
    cs.create_instance("gfx05", vk::API_VERSION_1_1, ids.instance);
    cs.enumerate_physical_devices(ids.instance, &[ids.physical_device])?;
    cs.get_physical_device_memory_properties(ids.physical_device);
    Ok(())
}

/// The device and everything the frame needs.
fn batch_two(cs: &mut Cs, ids: &Ids, memory_type: u32) -> Result<(), ProtocolError> {
    cs.create_device(ids.physical_device, ids.device, &["VK_KHR_dynamic_rendering"], true)?;
    cs.get_device_queue2(ids.device, 0, 1, ids.queue);
    cs.create_buffer(ids.device, ids.buffer, BYTES, vk::BUFFER_USAGE_TRANSFER_DST)?;
    cs.allocate_memory(ids.device, ids.memory, BYTES, memory_type)?;
    cs.bind_buffer_memory(ids.device, ids.buffer, ids.memory, 0);
    cs.create_image(
        ids.device,
        ids.image,
        &ImageCreateInfo {
            format: vk::R8G8B8A8_UNORM,
            width: WIDTH,
            height: HEIGHT,
            usage: vk::IMAGE_USAGE_COLOR_ATTACHMENT | vk::IMAGE_USAGE_TRANSFER_SRC,
        },
    )?;
    cs.allocate_memory(ids.device, ids.image_memory, BYTES, memory_type)?;
    cs.bind_image_memory(ids.device, ids.image, ids.image_memory, 0);
    cs.create_image_view(ids.device, ids.view, ids.image, vk::R8G8B8A8_UNORM);
    cs.create_shader_module(ids.device, ids.vertex, &SHADER)?;
    cs.create_shader_module(ids.device, ids.fragment, &SHADER)?;
    cs.create_pipeline_layout(ids.device, ids.layout)?;
    cs.create_graphics_pipeline(
        ids.device,
        ids.pipeline,
        &GraphicsPipeline {
            layout: ids.layout,
            vertex: ShaderStage { stage: vk::SHADER_STAGE_VERTEX, module: ids.vertex },
            fragment: ShaderStage { stage: vk::SHADER_STAGE_FRAGMENT, module: ids.fragment },
            color_format: vk::R8G8B8A8_UNORM,
        },
    )?;
    cs.create_command_pool(ids.device, ids.pool, 0)?;
    cs.allocate_command_buffers(ids.device, ids.pool, &[ids.command_buffer])?;
    cs.create_fence(ids.device, ids.fence)?;
    Ok(())
}

/// One frame: the triangle into the image, the image into the buffer,
/// submitted and waited for inside the submission.
fn batch_three(cs: &mut Cs, ids: &Ids) -> Result<(), ProtocolError> {
    cs.begin_command_buffer(ids.command_buffer, true);
    cs.cmd_pipeline_barrier(
        ids.command_buffer,
        vk::PIPELINE_STAGE_TOP_OF_PIPE,
        vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT,
        &[ImageBarrier {
            src_access: 0,
            dst_access: vk::ACCESS_COLOR_ATTACHMENT_WRITE,
            old_layout: vk::IMAGE_LAYOUT_UNDEFINED,
            new_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            image: ids.image,
        }],
    )?;
    cs.cmd_begin_rendering(
        ids.command_buffer,
        &Rendering {
            area: Rect { x: 0, y: 0, width: WIDTH, height: HEIGHT },
            image_view: ids.view,
            image_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            clear: [0.0, 0.0, 0.25, 1.0],
        },
    )?;
    cs.cmd_bind_pipeline(ids.command_buffer, ids.pipeline);
    cs.cmd_set_viewport(
        ids.command_buffer,
        &Viewport {
            x: 0.0,
            y: 0.0,
            width: WIDTH as f32,
            height: HEIGHT as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        },
    )?;
    cs.cmd_set_scissor(ids.command_buffer, Rect { x: 0, y: 0, width: WIDTH, height: HEIGHT })?;
    cs.cmd_draw(ids.command_buffer, 3);
    cs.cmd_end_rendering(ids.command_buffer);
    cs.cmd_pipeline_barrier(
        ids.command_buffer,
        vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT,
        vk::PIPELINE_STAGE_TRANSFER,
        &[ImageBarrier {
            src_access: vk::ACCESS_COLOR_ATTACHMENT_WRITE,
            dst_access: vk::ACCESS_TRANSFER_READ,
            old_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            new_layout: vk::IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            image: ids.image,
        }],
    )?;
    cs.cmd_copy_image_to_buffer(
        ids.command_buffer,
        &ImageToBuffer {
            image: ids.image,
            src_layout: vk::IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            buffer: ids.buffer,
            buffer_offset: 0,
            width: WIDTH,
            height: HEIGHT,
        },
    )?;
    cs.end_command_buffer(ids.command_buffer);
    cs.queue_submit(ids.queue, &[ids.command_buffer], ids.fence)?;
    cs.wait_for_fences(ids.device, &[ids.fence], u64::MAX)
}

fn batch_four(cs: &mut Cs, ids: &Ids) -> Result<(), ProtocolError> {
    cs.destroy(cmd::DESTROY_FENCE, ids.device, ids.fence);
    cs.destroy(cmd::DESTROY_COMMAND_POOL, ids.device, ids.pool);
    cs.destroy(cmd::DESTROY_PIPELINE, ids.device, ids.pipeline);
    cs.destroy(cmd::DESTROY_PIPELINE_LAYOUT, ids.device, ids.layout);
    cs.destroy(cmd::DESTROY_SHADER_MODULE, ids.device, ids.vertex);
    cs.destroy(cmd::DESTROY_SHADER_MODULE, ids.device, ids.fragment);
    cs.destroy(cmd::DESTROY_IMAGE_VIEW, ids.device, ids.view);
    cs.destroy(cmd::DESTROY_IMAGE, ids.device, ids.image);
    cs.destroy(cmd::DESTROY_BUFFER, ids.device, ids.buffer);
    cs.destroy(cmd::FREE_MEMORY, ids.device, ids.memory);
    cs.destroy(cmd::FREE_MEMORY, ids.device, ids.image_memory);
    cs.destroy_device(ids.device);
    cs.destroy_instance(ids.instance);
    Ok(())
}

fn whole_stream() -> Result<Cs, ProtocolError> {
    let ids = Ids::new();
    let mut cs = Cs::new();
    batch_one(&mut cs, &ids)?;
    batch_two(&mut cs, &ids, 0)?;
    batch_three(&mut cs, &ids)?;
    batch_four(&mut cs, &ids)?;
    Ok(cs)
}

#[test]
fn the_whole_stream_is_whole_words_and_within_a_few_submissions() {
    let cs = whole_stream().expect("the stream writes");
    let bytes = cs.as_bytes().expect("whole words, bounded");
    assert!(bytes.len().is_multiple_of(4));
    // Every command's length is a positive multiple of four, and the
    // commands cover the stream.
    let mut at = 0;
    let mut with_reply = 0;
    for (cmd_type, shape, len) in cs.commands() {
        assert!(len >= 8 && len.is_multiple_of(4), "command {cmd_type}: {len} bytes");
        assert_eq!(&bytes[at..at + 4], &cmd_type.to_le_bytes());
        let flags = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("4"));
        assert_eq!(flags, u32::from(shape != Shape::None), "command {cmd_type}'s reply flag");
        with_reply += usize::from(shape != Shape::None);
        at += len;
    }
    assert_eq!(at, bytes.len());
    assert_eq!(with_reply, cs.commands().len(), "every command of GFX-05 asks for its reply");
    assert!(cs.len() <= MAX_SUBMIT, "{} bytes", cs.len());
    // The replies' bound is a few hundred words.
    assert!(cs.reply_len() < 4096, "{}", cs.reply_len());
}

#[test]
fn the_host_takes_every_command_and_its_replies_read_back() {
    let Some(oracle) = oracle() else {
        eprintln!(
            "R9: the Venus oracle is not built; see target/gates/gpu/14-02-T7/oracle/build.sh"
        );
        return;
    };
    let cs = whole_stream().expect("the stream writes");
    let dir = std::env::temp_dir().join(format!("r9-venus-oracle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let stream = dir.join("stream.bin");
    let replies = dir.join("replies.bin");
    std::fs::write(&stream, cs.as_bytes().expect("the stream")).expect("write the stream");

    let out = Command::new(&oracle)
        .arg("replies")
        .arg(&stream)
        .arg(&replies)
        .output()
        .expect("run the oracle");
    let text = String::from_utf8_lossy(&out.stdout);
    let written = std::fs::read(&replies);
    if std::env::var_os("R9_VENUS_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(
        out.status.success(),
        "the host's decoders refused the stream:\n{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Command by command: the host read each command's own length.
    let lines: Vec<&str> = text.lines().filter(|line| line.starts_with("COMMAND ")).collect();
    let commands = cs.commands();
    assert_eq!(lines.len(), commands.len(), "{text}");
    for (line, (cmd_type, _, len)) in lines.iter().zip(&commands) {
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(words[1], cmd_type.to_string(), "{line}");
        assert_eq!(
            words[3],
            len.to_string(),
            "command {cmd_type}: the host read another length: {line}"
        );
        assert_eq!(words[4], "ok", "{line}");
    }

    // The host's replies, read back: every command succeeded, every id is
    // the one the stream chose, and the memory properties are the oracle's
    // canned device.
    let bytes = written.expect("the host wrote its replies");
    let replies = read_replies(&cs, &bytes).expect("the replies read back");
    assert_eq!(replies.len(), commands.len());
    assert!(replies.iter().all(Reply::is_ok), "{replies:?}");
    let reply_of =
        |cmd_type: u32| replies.iter().find(|reply| reply.cmd_type == cmd_type).expect("asked");
    let ids = Ids::new();
    assert_eq!(reply_of(cmd::CREATE_INSTANCE).id, Some(ids.instance));
    assert_eq!(reply_of(cmd::ENUMERATE_PHYSICAL_DEVICES).ids, vec![ids.physical_device]);
    assert_eq!(reply_of(cmd::CREATE_DEVICE).id, Some(ids.device));
    assert_eq!(reply_of(cmd::GET_DEVICE_QUEUE2).id, Some(ids.queue));
    assert_eq!(reply_of(cmd::ALLOCATE_MEMORY).id, Some(ids.memory));
    assert_eq!(reply_of(cmd::ALLOCATE_COMMAND_BUFFERS).ids, vec![ids.command_buffer]);
    assert_eq!(reply_of(cmd::CREATE_GRAPHICS_PIPELINES).ids, vec![ids.pipeline]);
    let memory = reply_of(cmd::GET_PHYSICAL_DEVICE_MEMORY_PROPERTIES)
        .memory
        .clone()
        .expect("the properties");
    assert_eq!(memory.memory_types.len(), 2);
    assert_eq!(memory.memory_heaps.len(), 1);
    assert_eq!(memory.memory_heaps[0].size, 1 << 33);
    assert_eq!(
        memory.find_type(vk::MEMORY_PROPERTY_HOST_VISIBLE | vk::MEMORY_PROPERTY_HOST_COHERENT),
        Some(0)
    );
    assert_eq!(memory.find_type(!vk::MEMORY_PROPERTY_DEVICE_LOCAL), None);
    assert!(
        bytes.len() <= cs.reply_len(),
        "the host wrote {} over a bound of {}",
        bytes.len(),
        cs.reply_len()
    );
}

#[test]
fn the_host_decodes_standard_copy_buffer_to_image_and_barriers() {
    let Some(oracle) = oracle() else {
        eprintln!(
            "R9: the Venus oracle is not built; see target/gates/gpu/14-02-T7/oracle/build.sh"
        );
        return;
    };
    let ids = Ids::new();
    let mut cs = Cs::new();
    batch_one(&mut cs, &ids).expect("batch one");
    batch_two(&mut cs, &ids, 0).expect("batch two");
    cs.begin_command_buffer(ids.command_buffer, true);
    cs.cmd_pipeline_barrier(
        ids.command_buffer,
        vk::PIPELINE_STAGE_TOP_OF_PIPE,
        vk::PIPELINE_STAGE_TRANSFER,
        &[ImageBarrier {
            src_access: 0,
            dst_access: vk::ACCESS_TRANSFER_WRITE,
            old_layout: vk::IMAGE_LAYOUT_UNDEFINED,
            new_layout: vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            image: ids.image,
        }],
    )
    .expect("pre barrier");
    cs.cmd_copy_buffer_to_image(
        ids.command_buffer,
        ids.buffer,
        ids.image,
        vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        &[BufferImageCopy::tightly_packed(0, 3, 4, 5, 3)],
    )
    .expect("copy");
    cs.cmd_pipeline_barrier(
        ids.command_buffer,
        vk::PIPELINE_STAGE_TRANSFER,
        vk::PIPELINE_STAGE_FRAGMENT_SHADER,
        &[ImageBarrier {
            src_access: vk::ACCESS_TRANSFER_WRITE,
            dst_access: vk::ACCESS_SHADER_READ,
            old_layout: vk::IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            new_layout: vk::IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            image: ids.image,
        }],
    )
    .expect("post barrier");
    cs.end_command_buffer(ids.command_buffer);
    cs.queue_submit(ids.queue, &[ids.command_buffer], ids.fence).expect("submit");
    cs.wait_for_fences(ids.device, &[ids.fence], u64::MAX).expect("wait");

    let dir = std::env::temp_dir().join(format!("r9-venus-copy-oracle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let stream = dir.join("stream.bin");
    let replies_path = dir.join("replies.bin");
    std::fs::write(&stream, cs.as_bytes().expect("stream")).expect("write stream");
    let out = Command::new(&oracle)
        .arg("replies")
        .arg(&stream)
        .arg(&replies_path)
        .output()
        .expect("run oracle");
    let text = String::from_utf8_lossy(&out.stdout);
    let written = std::fs::read(&replies_path).ok();
    if std::env::var_os("R9_VENUS_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(
        out.status.success(),
        "host decoder refused copy/barrier stream:\n{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let copy_line = text
        .lines()
        .find(|line| line.starts_with("COPY "))
        .unwrap_or_else(|| panic!("no COPY line in oracle output:\n{text}"));
    assert_eq!(
        copy_line, "COPY 7 1 REGION 0 5 3 1 0 0 1 3 4 0 5 3 1",
        "oracle decoded copy fields:\n{text}"
    );
    let barrier_lines: Vec<&str> =
        text.lines().filter(|line| line.starts_with("BARRIER ")).collect();
    assert_eq!(barrier_lines.len(), 2, "{text}");
    assert_eq!(
        barrier_lines[0],
        "BARRIER 1 4096 0 0 0 1 IMAGE 45 0 4096 0 7 4294967295 4294967295 1 0 1 0 1",
        "{text}"
    );
    assert_eq!(
        barrier_lines[1],
        "BARRIER 4096 128 0 0 0 1 IMAGE 45 4096 32 7 5 4294967295 4294967295 1 0 1 0 1",
        "{text}"
    );
    let replies = read_replies(&cs, &written.expect("host replies")).expect("read replies");
    assert_eq!(
        replies.len(),
        cs.commands().iter().filter(|(_, shape, _)| *shape != Shape::None).count()
    );
    assert!(replies.iter().all(Reply::is_ok), "{replies:?}");
}

#[test]
fn replies_read_back_from_the_layouts() {
    // Hand-made from the reply encoders: what three commands' replies
    // look like when all succeed.
    let ids = Ids::new();
    let mut cs = Cs::new();
    cs.create_instance("gfx05", vk::API_VERSION_1_1, ids.instance);
    cs.enumerate_physical_devices(ids.instance, &[ids.physical_device]).expect("writes");
    cs.get_device_queue2(ids.device, 0, 1, ids.queue);
    cs.cmd_draw(ids.command_buffer, 3);
    cs.queue_submit(ids.queue, &[ids.command_buffer], ids.fence).expect("writes");

    let mut bytes = Vec::new();
    let u32_at = |bytes: &mut Vec<u8>, value: u32| bytes.extend_from_slice(&value.to_le_bytes());
    u32_at(&mut bytes, cmd::CREATE_INSTANCE);
    u32_at(&mut bytes, SUCCESS as u32);
    bytes.extend_from_slice(&1u64.to_le_bytes());
    bytes.extend_from_slice(&ids.instance.to_le_bytes());
    u32_at(&mut bytes, cmd::ENUMERATE_PHYSICAL_DEVICES);
    u32_at(&mut bytes, SUCCESS as u32);
    bytes.extend_from_slice(&1u64.to_le_bytes());
    u32_at(&mut bytes, 1);
    bytes.extend_from_slice(&1u64.to_le_bytes());
    bytes.extend_from_slice(&ids.physical_device.to_le_bytes());
    u32_at(&mut bytes, cmd::GET_DEVICE_QUEUE2);
    bytes.extend_from_slice(&1u64.to_le_bytes());
    bytes.extend_from_slice(&ids.queue.to_le_bytes());
    u32_at(&mut bytes, cmd::CMD_DRAW);
    u32_at(&mut bytes, cmd::QUEUE_SUBMIT);
    u32_at(&mut bytes, SUCCESS as u32);
    // The stream may carry more than its replies: a load of the bound.
    bytes.extend_from_slice(&[0u8; 64]);

    let replies = read_replies(&cs, &bytes).expect("the replies read back");
    assert_eq!(replies.len(), 5);
    assert_eq!(replies[0].id, Some(ids.instance));
    assert_eq!(replies[1].count, Some(1));
    assert_eq!(replies[1].ids, vec![ids.physical_device]);
    assert_eq!(replies[2].id, Some(ids.queue));
    assert_eq!(replies[2].ret, None);
    assert_eq!(replies[4].ret, Some(SUCCESS));
    assert!(replies.iter().all(Reply::is_ok));
    assert_eq!(cs.reply_len(), bytes.len() - 64);

    // A reply of another type, a truncated one, a count that lies.
    let mut bad = bytes.clone();
    bad[0..4].copy_from_slice(&cmd::CREATE_DEVICE.to_le_bytes());
    assert_eq!(
        read_replies(&cs, &bad),
        Err(ProtocolError::WrongReply { cmd_type: cmd::CREATE_INSTANCE, got: cmd::CREATE_DEVICE })
    );
    assert_eq!(read_replies(&cs, &bytes[..20]), Err(ProtocolError::Short));
    // The enumeration's array size (a u64 at 44) is not its count (a u32
    // at 40).
    let mut bad = bytes.clone();
    bad[44..48].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        read_replies(&cs, &bad),
        Err(ProtocolError::BadCount { cmd_type: cmd::ENUMERATE_PHYSICAL_DEVICES, want: 1, got: 2 })
    );
}
