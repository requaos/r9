//! acme and the plumber: B3 sends the word under the click (Harvey
//! `look3`), `edit` messages open files at their address or show data,
//! Del and Put notify `close` and `put`, and B3 on `file:line` opens the
//! file at the line through the real plumber and Harvey's rules.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use acme::{AcmeFs, Action, RuneRange, TextId};
use r9_9p::{Msg, NOFID};
use r9_draw::geom::Rectangle;
use r9_plumb::{Plumbattr, Plumbmsg, pack, unpack};

type Sent = Arc<Mutex<Vec<Plumbmsg>>>;

fn acme() -> AcmeFs {
    AcmeFs::new(Rectangle::from_coords(0, 0, 800, 600))
}

fn recording(fs: &mut AcmeFs, accept: bool) -> Sent {
    let sent: Sent = Arc::default();
    let record = sent.clone();
    fs.plumbsend = Some(Box::new(move |m| {
        record.lock().unwrap().push(m.clone());
        accept
    }));
    sent
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("acme-plumb-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn b3_sends_the_word_under_the_click_with_its_offset() {
    let mut fs = acme();
    let sent = recording(&mut fs, true);
    let id = fs.alloc_window("/usr/glenda/notes", "see main.c:12 now", None);
    let action = fs.look3(TextId::Body(id), 6, 6, false);
    assert_eq!(action, Action::Looked { token: "main.c:12".into() });
    let m = sent.lock().unwrap()[0].clone();
    assert_eq!(m.src, b"acme");
    assert_eq!(m.dst, b"");
    assert_eq!(m.wdir, b"/usr/glenda");
    assert_eq!(m.r#type, b"text");
    assert_eq!(m.attr, [Plumbattr::new("click", "2")]);
    assert_eq!(m.data, b"main.c:12");
}

#[test]
fn a_selection_is_sent_whole_and_a_blank_click_sends_nothing() {
    let mut fs = acme();
    let sent = recording(&mut fs, true);
    let id = fs.alloc_window("", "two words here", None);
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::new(0, 9);
    fs.look3(TextId::Body(id), 4, 4, false);
    let m = sent.lock().unwrap()[0].clone();
    assert_eq!((m.data, m.attr, m.wdir), (b"two words".to_vec(), Vec::new(), b"/".to_vec()));
    fs.docs.get_mut(&id).unwrap().sel = RuneRange::caret(0);
    let id = fs.alloc_window("", "a  b", None);
    assert_eq!(fs.look3(TextId::Body(id), 2, 2, false), Action::None);
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn a_refused_message_is_looked_up_by_acme_itself() {
    let mut fs = acme();
    let sent = recording(&mut fs, false);
    let id = fs.alloc_window("", "find me then find me", None);
    fs.look3(TextId::Body(id), 1, 1, false);
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert_eq!(fs.docs[&id].sel, RuneRange::new(0, 4));
}

#[test]
fn edit_messages_open_the_file_at_its_address_or_show_their_data() {
    let dir = scratch("edit");
    let file = dir.join("lines.txt");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    let mut fs = acme();
    let mut m = Plumbmsg::text("plumb", "edit", "/", file.to_str().unwrap().as_bytes());
    m.attr.push(Plumbattr::new("addr", "2"));
    let id = fs.plumb_message(&m).unwrap();
    assert_eq!(fs.docs[&id].path, file.to_str().unwrap());
    assert_eq!(fs.docs[&id].sel, RuneRange::new(4, 8));
    assert_eq!(fs.layout.focused(), Some(id));

    let mut shown = Plumbmsg::text("plumb", "edit", "/usr/glenda", b"some data");
    shown.attr.push(Plumbattr::new("action", "showdata"));
    let id = fs.plumb_message(&shown).unwrap();
    assert_eq!(fs.docs[&id].path, "/usr/glenda/Untitled-1");
    assert_eq!(fs.docs[&id].body.as_string(), "some data");
    assert!(!fs.docs[&id].dirty);
    shown.attr.push(Plumbattr::new("filename", "/tmp/x"));
    let id = fs.plumb_message(&shown).unwrap();
    assert_eq!(fs.docs[&id].path, "/tmp/x");
    shown.attr.pop();
    shown.attr.push(Plumbattr::new("filename", "notes.txt"));
    let id = fs.plumb_message(&shown).unwrap();
    assert_eq!(fs.docs[&id].path, "/usr/glenda/notes.txt");

    let mut image = m.clone();
    image.r#type = b"image".to_vec();
    assert_eq!(fs.plumb_message(&image), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn del_and_put_tell_the_plumber() {
    let dir = scratch("notify");
    let file = dir.join("f.c");
    std::fs::write(&file, "x").unwrap();
    let mut fs = acme();
    let sent = recording(&mut fs, true);
    let col = fs.layout.default_column();
    let id = fs.open_path(col, file.to_str().unwrap(), None);
    fs.apply_tag_command(id, "Put");
    fs.apply_tag_command(id, "Del");
    let sent = sent.lock().unwrap();
    let got: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> =
        sent.iter().map(|m| (m.dst.clone(), m.wdir.clone(), m.data.clone())).collect();
    let (d, f) =
        (dir.to_str().unwrap().as_bytes().to_vec(), file.to_str().unwrap().as_bytes().to_vec());
    assert_eq!(got, [(b"put".to_vec(), d.clone(), f.clone()), (b"close".to_vec(), d, f)]);
    let _ = std::fs::remove_dir_all(dir);
}

/// The plumber with Harvey's rules (the staged `/usr/glenda/lib/plumbing`,
/// which includes `basic` and `fileaddr`), acme as the `edit` reader.
struct Plumber {
    fsys: plumber::Fsys,
}

impl Plumber {
    fn new() -> Plumber {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../../xtask/fixtures/root/sys/lib/plumb")
            .canonicalize()
            .unwrap();
        let mut rules = plumber::Rules::new();
        rules.cwd = Some(fixtures.clone());
        let file = "../../../usr/glenda/lib/plumbing";
        rules.readrules(file, std::fs::read(fixtures.join(file)).unwrap()).unwrap();
        let mut fsys = plumber::Fsys::new(rules, "glenda", Box::new(|_: Vec<Vec<u8>>| {}));
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        };
        assert!(matches!(fsys.handle(attach)[..], [Msg::Rattach { .. }]));
        for (fid, name, mode) in [(1, "send", 1), (2, "edit", 0)] {
            let walk = Msg::Twalk { tag: 2, fid: 0, newfid: fid, wname: vec![name.into()] };
            assert!(matches!(fsys.handle(walk)[..], [Msg::Rwalk { .. }]));
            assert!(matches!(
                fsys.handle(Msg::Topen { tag: 3, fid, mode })[..],
                [Msg::Ropen { .. }]
            ));
        }
        Plumber { fsys }
    }
}

#[test]
fn b3_on_file_line_opens_the_file_at_the_line_through_the_plumber() {
    let dir = scratch("e2e");
    let target = dir.join("main.c");
    std::fs::write(&target, "int x;\nint main(void)\n{\n}\n").unwrap();
    let notes = dir.join("notes");
    std::fs::write(&notes, "fix main.c:2 today\n").unwrap();

    let plumber = Arc::new(Mutex::new(Plumber::new()));
    let edit: Arc<Mutex<Vec<Plumbmsg>>> = Arc::default();
    let mut fs = acme();
    let (p, e) = (plumber.clone(), edit.clone());
    fs.plumbsend = Some(Box::new(move |m| {
        let mut p = p.lock().unwrap();
        // acme's plumbproc has a read waiting on the edit port.
        assert!(p.fsys.handle(Msg::Tread { tag: 9, fid: 2, offset: 0, count: 8192 }).is_empty());
        let replies = p.fsys.handle(Msg::Twrite { tag: 10, fid: 1, offset: 0, data: pack(m) });
        let mut ok = false;
        for r in replies {
            match r {
                Msg::Rread { data, .. } => e.lock().unwrap().push(unpack(&data).unwrap()),
                Msg::Rwrite { .. } => ok = true,
                _ => {}
            }
        }
        ok
    }));
    let col = fs.layout.default_column();
    let id = fs.open_path(col, notes.to_str().unwrap(), None);
    fs.look3(TextId::Body(id), 6, 6, false);

    let delivered = edit.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].dst, b"edit");
    assert_eq!(delivered[0].data, target.to_str().unwrap().as_bytes());
    assert_eq!(delivered[0].lookup("addr"), Some(&b"2"[..]));
    fs.pending_plumb.extend(delivered);
    while let Some(m) = fs.pending_plumb.pop_front() {
        fs.plumb_message(&m);
    }
    let opened = fs.docs.values().find(|d| d.path == target.to_str().unwrap()).unwrap();
    assert_eq!(opened.sel, RuneRange::new(7, 22));
    assert_eq!(fs.layout.focused(), Some(opened.id));
    let _ = std::fs::remove_dir_all(dir);
}
