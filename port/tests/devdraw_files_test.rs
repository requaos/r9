//! H7 golden pins for the `#i` per-client files against Harvey devdraw.c
//! and draw(3): the `new`→`ctl` conversion, the one-shot 144-byte info
//! block, 4-byte image-id writes, `r` readback through `data`, 20-byte
//! `refresh` records and the 256-line text `colormap`.

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devdraw::{
    CHAN_GREY1, CHAN_RGBA32, COLORMAP_LINE, CTL_RECORD, DrawDevice, NODE_CTL, REFRESH_RECORD, Rect,
    qid_client, qid_node,
};

fn open_new(dev: &mut DrawDevice) -> (u32, Chan) {
    let new = dev.walk(&dev.attach(), b"new").expect("walk new");
    let ctl = dev.open(&new, ORDWR).expect("open new");
    (qid_client(ctl.qid.path), ctl)
}

fn walk_file(dev: &DrawDevice, id: u32, name: &[u8]) -> Chan {
    let dir = dev.walk(&dev.attach(), id.to_string().as_bytes()).expect("client dir");
    dev.walk(&dir, name).expect("walk file")
}

fn open_file(dev: &mut DrawDevice, id: u32, name: &[u8], mode: u32) -> Chan {
    let file = walk_file(dev, id, name);
    dev.open(&file, mode).expect("open file")
}

fn rect_bytes(r: Rect) -> Vec<u8> {
    [r.min.x, r.min.y, r.max.x, r.max.y].iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// draw(3) `b`: id screenid refresh chan repl R clipr color.
fn alloc(id: u32, chan: u32, r: Rect) -> Vec<u8> {
    let mut p = vec![b'b'];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(0);
    p.extend_from_slice(&chan.to_le_bytes());
    p.push(0);
    p.extend_from_slice(&rect_bytes(r));
    p.extend_from_slice(&rect_bytes(r));
    p.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(p.len(), 51);
    p
}

fn load(id: u32, r: Rect, data: &[u8]) -> Vec<u8> {
    let mut p = vec![b'y'];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&rect_bytes(r));
    p.extend_from_slice(data);
    p
}

/// draw(3) `r id[4] R[4*4]`: 21 bytes.
fn readback(id: u32, r: Rect) -> Vec<u8> {
    let mut p = vec![b'r'];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&rect_bytes(r));
    assert_eq!(p.len(), 21);
    p
}

/// Harvey's `"%11d %11d %11s %11d ..."`: each field right-justified in 11, then a space.
fn info(fields: [&str; 12]) -> Vec<u8> {
    fields.iter().flat_map(|f| format!("{f:>11} ").into_bytes()).collect()
}

#[test]
fn new_opens_as_the_busy_ctl_and_reads_the_info_block_once() {
    let mut dev = DrawDevice::with_screen(8, 6);
    let (id, mut ctl) = open_new(&mut dev);
    assert_eq!(qid_node(ctl.qid.path), NODE_CTL);
    let mut short = [0u8; CTL_RECORD - 1];
    assert!(dev.read(&mut ctl, &mut short, 0).is_err(), "Eshortread under 144 bytes");
    let mut buf = [0u8; 200];
    assert_eq!(dev.read(&mut ctl, &mut buf, 0).expect("info"), 144);
    let want = info(["1", "0", "r8g8b8a8", "0", "0", "0", "8", "6", "0", "0", "8", "6"]);
    assert_eq!(&buf[..144], &want[..]);
    assert_eq!(&buf[..36], b"          1           0    r8g8b8a8 ", "client id, infoid, chantostr");
    assert!(dev.read(&mut ctl, &mut buf, 0).is_err(), "infoid is -1 after one read");

    let file = walk_file(&dev, id, b"ctl");
    assert!(dev.open(&file, ORDWR).is_err(), "Einuse: new already holds ctl");
}

#[test]
fn four_byte_ctl_writes_select_the_reported_image() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, mut ctl) = open_new(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", OWRITE);
    dev.write(&mut data, &alloc(7, CHAN_GREY1, Rect::from_coords(1, 2, 9, 3)), 0).expect("b");

    assert_eq!(dev.write(&mut ctl, &7u32.to_le_bytes(), 0).expect("infoid"), 4);
    let mut buf = [0u8; 144];
    dev.read(&mut ctl, &mut buf, 0).expect("image 7 info");
    assert_eq!(&buf[..], &info(["1", "7", "k1", "0", "1", "2", "9", "3", "1", "2", "9", "3"])[..]);

    dev.write(&mut ctl, &0u32.to_le_bytes(), 0).expect("screen");
    dev.read(&mut ctl, &mut buf, 0).expect("screen info");
    assert_eq!(&buf[12..24], b"          0 ");

    dev.write(&mut ctl, &99u32.to_le_bytes(), 0).expect("ids are not checked on write");
    assert!(dev.read(&mut ctl, &mut buf, 0).is_err(), "Enodrawimage on read");
}

#[test]
fn named_attach_sets_infoid_for_the_libdraw_pread() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (owner, _owner_ctl) = open_new(&mut dev);
    let mut owner_data = open_file(&mut dev, owner, b"data", OWRITE);
    dev.write(&mut owner_data, &alloc(3, CHAN_RGBA32, Rect::from_coords(0, 0, 4, 2)), 0)
        .expect("b");
    let mut publish = vec![b'N'];
    publish.extend_from_slice(&3u32.to_le_bytes());
    publish.extend_from_slice(&[1, 3]);
    publish.extend_from_slice(b"win");
    dev.write(&mut owner_data, &publish, 0).expect("N");

    let (child, mut child_ctl) = open_new(&mut dev);
    let mut buf = [0u8; 144];
    dev.read(&mut child_ctl, &mut buf, 0).expect("first read");
    let mut child_data = open_file(&mut dev, child, b"data", ORDWR);
    let mut attach = vec![b'n'];
    attach.extend_from_slice(&12u32.to_le_bytes());
    attach.push(3);
    attach.extend_from_slice(b"win");
    dev.write(&mut child_data, &attach, 0).expect("n");
    dev.read(&mut child_ctl, &mut buf, 0).expect("alloc.c pread after n");
    assert_eq!(
        &buf[..],
        &info(["2", "12", "r8g8b8a8", "0", "0", "0", "4", "2", "0", "0", "4", "2"])[..]
    );
}

#[test]
fn r9_text_verbs_go_through_the_init_fd() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, mut ctl) = open_new(&mut dev);
    dev.write(&mut ctl, b"composite on\n", 0).expect("composite on via new");
    dev.write(&mut ctl, b"label rio\n", 0).expect("label via new");
    assert!(dev.write(&mut ctl, b"bogus\n", 0).is_err());
    let damage = open_file(&mut dev, id, b"damage", OREAD);
    assert_eq!(qid_client(damage.qid.path), id);
}

#[test]
fn r_reads_back_pixels_in_memory_order_through_data_once() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _ctl) = open_new(&mut dev);
    let mut data = open_file(&mut dev, id, b"data", ORDWR);
    let mut buf = [0u8; 64];
    assert!(dev.read(&mut data, &mut buf, 0).is_err(), "no draw data before r");

    let row = Rect::from_coords(0, 0, 2, 1);
    let pixels = [0x11, 0x22, 0x33, 0x44, 0xFF, 0x00, 0x00, 0xFF];
    dev.write(&mut data, &alloc(1, CHAN_RGBA32, row), 0).expect("b");
    dev.write(&mut data, &load(1, row, &pixels), 0).expect("y");
    dev.write(&mut data, &readback(1, row), 0).expect("r");
    assert!(dev.read(&mut data, &mut buf[..7], 0).is_err(), "Eshortread keeps the data");
    assert_eq!(dev.read(&mut data, &mut buf, 0).expect("data read"), 8);
    assert_eq!(&buf[..8], &pixels);
    assert!(dev.read(&mut data, &mut buf, 0).is_err(), "readdata is freed after one read");

    let k1 = Rect::from_coords(3, 0, 13, 1);
    dev.write(&mut data, &alloc(2, CHAN_GREY1, k1), 0).expect("k1");
    dev.write(&mut data, &load(2, k1, &[0b0001_0110, 0b1000_0000]), 0).expect("y k1");
    dev.write(&mut data, &readback(2, Rect::from_coords(4, 0, 12, 1)), 0).expect("r k1");
    assert_eq!(dev.read(&mut data, &mut buf, 0).expect("k1 read"), 2, "bytesperline(4..12, 1)");
    assert_eq!(&buf[..2], &[0b0000_0110, 0b1000_0000]);

    assert!(dev.write(&mut data, &readback(1, Rect::from_coords(0, 0, 3, 1)), 0).is_err());
    assert!(dev.read(&mut data, &mut buf, 0).is_err(), "a refused r leaves no data");
}

#[test]
fn refresh_records_are_twenty_bytes_and_combine_per_image() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _ctl) = open_new(&mut dev);
    let mut refresh = open_file(&mut dev, id, b"refresh", OREAD);
    let mut buf = [0u8; 3 * REFRESH_RECORD];
    assert!(dev.read(&mut refresh, &mut buf, 0).is_err(), "empty: the live read sleeps");
    dev.resize_screen(16, 4, 1);
    dev.resize_screen(4, 12, 1);
    assert!(dev.read(&mut refresh, &mut buf[..REFRESH_RECORD - 1], 0).is_err(), "Ebadarg");
    assert_eq!(dev.read(&mut refresh, &mut buf, 0).expect("refresh"), 20);
    let want: Vec<u8> = [0u32, 0, 0, 16, 12].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(&buf[..20], &want[..], "id 0 and combinerect of both screens");
}

#[test]
fn colormap_is_256_text_lines_and_takes_text_writes() {
    let mut dev = DrawDevice::with_screen(8, 8);
    let (id, _ctl) = open_new(&mut dev);
    let mut cmap = open_file(&mut dev, id, b"colormap", ORDWR);
    let mut text = vec![0u8; 256 * COLORMAP_LINE + 10];
    assert_eq!(dev.read(&mut cmap, &mut text, 0).expect("read"), 12288);
    assert_eq!(&text[..48], b"          0           0           0           0\n");
    assert_eq!(&text[255 * 48..256 * 48], b"        255         255         255         255\n");
    let mut tail = [0u8; 48];
    assert_eq!(dev.read(&mut cmap, &mut tail, 7 * 48).expect("readstr offset"), 48);
    assert_eq!(&tail, b"          7           7           7           7\n");

    let write = b"7 1 0x10 010\n  8\t250 251 252\n9 1 2";
    assert_eq!(dev.write(&mut cmap, write, 0).expect("write"), 29, "the unterminated line stays");
    dev.read(&mut cmap, &mut tail, 7 * 48).expect("line 7");
    assert_eq!(&tail, b"          7           1          16           8\n");
    dev.read(&mut cmap, &mut tail, 8 * 48).expect("line 8");
    assert_eq!(&tail, b"          8         250         251         252\n");
    for bad in [&b"256 0 0 0\n"[..], b"1 0 0 256\n", b"1 2 3\n", b"1 2 3 x\n"] {
        assert!(dev.write(&mut cmap, bad, 0).is_err(), "{}", String::from_utf8_lossy(bad));
    }
    let mut writer = open_file(&mut dev, id, b"colormap", OWRITE);
    dev.write(&mut writer, b"0 1 1 1\n", 0).expect("writecolmap opens OWRITE");
}
