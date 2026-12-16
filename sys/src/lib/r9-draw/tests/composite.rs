//! B2 compositor-managed presentation: ABI vectors, damage decoding, the
//! composite probe and root client ids, all over injected transports.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::rc::Rc;

use r9_draw::color::RGBA32;
use r9_draw::damage::{CompositeSupport, DamageReader, DevDrawFiles, DrawFiles};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;
use r9_draw::wire::{self, DrawCtl, WireError};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn rect_record(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Vec<u8> {
    [min_x, min_y, max_x, max_y].iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn composite_on_vector() {
    assert_eq!(hex(wire::COMPOSITE_ON.as_bytes()), "636f6d706f73697465206f6e0a");
}

#[test]
fn damage_record_vectors() {
    let r = Rectangle::from_coords(10, 20, 30, 40);
    assert_eq!(hex(&wire::encode_damage_rect(r)), "0a000000140000001e00000028000000");
    let neg = wire::encode_damage_rect(Rectangle::from_coords(-1, 0, 0, 0));
    assert_eq!(hex(&neg[..4]), "ffffffff");
    let bytes = hex::decode_str("0a000000140000001e00000028000000");
    assert_eq!(wire::decode_damage(&bytes).unwrap(), vec![r]);
    let mut neg_bytes = bytes.clone();
    neg_bytes[..4].copy_from_slice(&[0xff; 4]);
    assert_eq!(wire::decode_damage(&neg_bytes).unwrap()[0].min.x, -1);
}

mod hex {
    pub fn decode_str(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}

#[test]
fn decode_damage_is_strict_about_length() {
    assert_eq!(wire::decode_damage(&[]).unwrap(), vec![]);
    assert_eq!(wire::decode_damage(&[0; 15]), Err(WireError::InvalidDamageLength(15)));
    assert_eq!(wire::decode_damage(&[0; 17]), Err(WireError::InvalidDamageLength(17)));
    let mut two = rect_record(1, 2, 3, 4);
    two.extend(rect_record(-5, -6, 7, 8));
    assert_eq!(
        wire::decode_damage(&two).unwrap(),
        vec![Rectangle::from_coords(1, 2, 3, 4), Rectangle::from_coords(-5, -6, 7, 8)]
    );
}

/// Replays scripted read results; `None` stands for "nothing pending" (0 bytes).
struct Script(VecDeque<Option<Vec<u8>>>);

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.pop_front().flatten() {
            Some(chunk) => {
                assert!(chunk.len() <= buf.len());
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
            None => Ok(0),
        }
    }
}

fn script(chunks: Vec<Option<Vec<u8>>>) -> DamageReader {
    DamageReader::new(Script(chunks.into()))
}

#[test]
fn clean_damage_reads_empty() {
    let mut reader = script(vec![None, None]);
    assert!(reader.poll().unwrap().is_empty());
    assert!(reader.poll().unwrap().is_empty());
}

#[test]
fn split_reads_reassemble_within_one_poll() {
    let rec = rect_record(10, 20, 30, 40);
    for split in [1, 7] {
        let mut reader =
            script(vec![Some(rec[..split].to_vec()), Some(rec[split..].to_vec()), None]);
        assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(10, 20, 30, 40)]);
        assert!(reader.poll().unwrap().is_empty());
    }
}

#[test]
fn partial_record_survives_across_polls() {
    let rec = rect_record(10, 20, 30, 40);
    for split in [1, 7] {
        let mut reader =
            script(vec![Some(rec[..split].to_vec()), None, Some(rec[split..].to_vec()), None]);
        assert!(reader.poll().unwrap().is_empty());
        assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(10, 20, 30, 40)]);
        assert!(reader.poll().unwrap().is_empty());
    }
}

#[test]
fn record_boundary_inside_a_read_keeps_the_tail() {
    let mut bytes = rect_record(1, 1, 2, 2);
    bytes.extend(rect_record(3, 3, 4, 4));
    let mut reader = script(vec![Some(bytes[..20].to_vec()), None, Some(bytes[20..].to_vec())]);
    assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(1, 1, 2, 2)]);
    assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(3, 3, 4, 4)]);
}

#[test]
fn overflow_screen_record_decodes() {
    let mut reader = script(vec![Some(rect_record(0, 0, 1024, 768)), None]);
    assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(0, 0, 1024, 768)]);
}

#[derive(Clone, Default)]
struct FakeFiles {
    log: Rc<RefCell<Vec<String>>>,
    damage_missing: bool,
    verb_refused: bool,
    damage: Vec<u8>,
    named: Option<DrawCtl>,
}

impl DrawFiles for FakeFiles {
    fn open_damage(&mut self, client_id: u32) -> io::Result<Box<dyn Read>> {
        self.log.borrow_mut().push(format!("open damage {client_id}"));
        if self.damage_missing {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such file"));
        }
        Ok(Box::new(io::Cursor::new(self.damage.clone())))
    }

    fn write_ctl(&mut self, client_id: u32, bytes: &[u8]) -> io::Result<()> {
        self.log
            .borrow_mut()
            .push(format!("ctl {client_id} {}", String::from_utf8_lossy(bytes).trim_end()));
        if self.verb_refused {
            return Err(io::Error::other("devdraw: unknown ctl verb"));
        }
        Ok(())
    }

    fn read_ctl(&mut self, client_id: u32) -> io::Result<DrawCtl> {
        self.log.borrow_mut().push(format!("read ctl {client_id}"));
        self.named.clone().ok_or_else(|| io::Error::other("no draw image"))
    }
}

fn root_ctl(client_id: u32) -> DrawCtl {
    let r = Rectangle::from_coords(0, 0, 640, 480);
    DrawCtl { client_id, image_id: 0, channel: RGBA32, replicated: false, rect: r, clipr: r }
}

#[derive(Clone, Default)]
struct Recording(Rc<RefCell<Vec<u8>>>);

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

fn root_display(files: &FakeFiles) -> (Display<Recording>, Recording) {
    let sent = Recording::default();
    let mut display = Display::from_ctl(sent.clone(), root_ctl(7));
    display.set_draw_files(files.clone());
    (display, sent)
}

#[test]
fn root_connection_has_client_id() {
    let display = Display::from_ctl(Vec::new(), root_ctl(42));
    assert_eq!(display.client_id(), Some(42));
    let text = b"          9           0      r8g8b8a8           0           0           0         640         480           0           0         640         480 ";
    let ctl = wire::parse_new_ctl(text).unwrap();
    assert_eq!(Display::from_ctl(Vec::new(), ctl).client_id(), Some(9));
    let bare = Display::new(Vec::new(), Rectangle::from_coords(0, 0, 1, 1), RGBA32);
    assert_eq!(bare.client_id(), None);
}

#[test]
fn probe_success_opens_damage_then_writes_verb() {
    let files = FakeFiles { damage: rect_record(10, 20, 30, 40), ..FakeFiles::default() };
    let (display, sent) = root_display(&files);
    let CompositeSupport::Enabled(mut reader) = display.enable_composite().unwrap() else {
        panic!("expected composite support");
    };
    assert_eq!(*files.log.borrow(), ["open damage 7", "ctl 7 composite on"]);
    assert!(sent.0.borrow().is_empty(), "probe must not touch the draw data channel");
    assert_eq!(reader.poll().unwrap(), vec![Rectangle::from_coords(10, 20, 30, 40)]);
    assert!(reader.poll().unwrap().is_empty());
}

#[test]
fn probe_absent_damage_is_unsupported_without_ctl_write() {
    let files = FakeFiles { damage_missing: true, ..FakeFiles::default() };
    let (display, _) = root_display(&files);
    let support = display.enable_composite().unwrap();
    assert!(matches!(support, CompositeSupport::Unsupported(_)));
    assert_eq!(*files.log.borrow(), ["open damage 7"]);
}

#[test]
fn probe_refused_verb_is_unsupported() {
    let files = FakeFiles { verb_refused: true, ..FakeFiles::default() };
    let (display, _) = root_display(&files);
    let CompositeSupport::Unsupported(reason) = display.enable_composite().unwrap() else {
        panic!("expected unsupported");
    };
    assert!(reason.contains("unknown ctl verb"), "{reason}");
    assert_eq!(*files.log.borrow(), ["open damage 7", "ctl 7 composite on"]);
}

#[test]
fn ctl_write_needs_a_client_id() {
    let files = FakeFiles::default();
    let mut bare = Display::new(Vec::new(), Rectangle::from_coords(0, 0, 1, 1), RGBA32);
    bare.set_draw_files(files.clone());
    assert!(bare.ctl_write("label x\n").is_err());
    assert!(bare.enable_composite().is_err());
    assert!(files.log.borrow().is_empty());
    let (display, _) = root_display(&files);
    display.ctl_write("label rio\n").unwrap();
    assert_eq!(*files.log.borrow(), ["ctl 7 label rio"]);
}

#[test]
fn named_attach_reads_the_record_through_the_held_ctl() {
    let win = Rectangle::from_coords(100, 50, 300, 250);
    let named = DrawCtl {
        client_id: 7,
        image_id: 10,
        channel: RGBA32,
        replicated: false,
        rect: win,
        clipr: Rectangle::from_coords(104, 54, 296, 246),
    };
    let files = FakeFiles { named: Some(named), ..FakeFiles::default() };
    let (mut display, sent) = root_display(&files);
    assert_eq!(display.attach_named_screen("win.3").unwrap(), win);
    assert_eq!(*files.log.borrow(), ["read ctl 7"]);
    let bytes = sent.0.borrow().clone();
    assert_eq!(bytes[0], b'n');
    assert_eq!(&bytes[5..11], b"\x05win.3");
    let id = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
    assert_eq!(display.screen.id(), id);
    assert_ne!(id, 0);
    assert_eq!(display.screen.rect(), win);
    assert_eq!(display.screen.clip_rect(), Rectangle::from_coords(104, 54, 296, 246));
}

#[test]
fn dev_draw_files_rereads_the_ctl_fd_it_was_given() {
    let path = std::env::temp_dir().join(format!("r9-draw-ctl-{}", std::process::id()));
    let record = wire::encode_ctl(&root_ctl(5)).unwrap();
    std::fs::write(&path, record).unwrap();
    let mut files = DevDrawFiles::with_ctl(std::fs::File::open(&path).unwrap());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(files.read_ctl(5).unwrap(), root_ctl(5));
    assert_eq!(files.read_ctl(5).unwrap(), root_ctl(5));
    assert!(DevDrawFiles::default().read_ctl(5).is_err());
}
