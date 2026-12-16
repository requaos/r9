//! Harvey `cmd/jpg` directions and formats: decoders write Plan 9 images,
//! `to*` tools read them.

use guitools::codec::{self, Format};
use guitools::jpgtools::{closestrgb, cmap2rgb, torgbv};
use guitools::pixel::{Image, Rgba};
use guitools::tools::run;

fn tool(name: &str, args: &[&str], stdin: &[u8]) -> (u8, Vec<u8>, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(name, &args, &mut &stdin[..], &mut out, &mut err);
    (code, out, String::from_utf8_lossy(&err).into_owned())
}

fn scratch(name: &str, data: &[u8]) -> String {
    let dir = std::env::temp_dir().join(format!("jpgtools-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, data).unwrap();
    path.display().to_string()
}

fn primaries() -> Image {
    let mut image = Image::new(2, 2);
    image.set(0, 0, Rgba::new(0, 0, 0));
    image.set(1, 0, Rgba::new(255, 255, 255));
    image.set(0, 1, Rgba::new(255, 0, 0));
    image.set(1, 1, Rgba::new(0, 0, 255));
    image
}

fn gradient(w: u32, h: u32) -> Image {
    let mut image = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let noise = ((x * 7919 + y * 104729) % 251) as u8;
            image.set(
                x,
                y,
                Rgba::new((x * 3) as u8, (y * 2) as u8, if x > w / 2 { noise } else { 90 }),
            );
        }
    }
    image
}

#[test]
fn the_rgbv_map_matches_harveys_tables() {
    for (i, rgb) in [
        (1, 0x000044),
        (16, 0x00DDDD),
        (17, 0x111111),
        (54, 0x0000FF),
        (100, 0x4F00EE),
        (200, 0xCC88CC),
        (240, 0xFF0000),
        (255, 0xFFFFFF),
    ] {
        assert_eq!(cmap2rgb(i), rgb, "rgbmap[{i}]");
    }
    let t = closestrgb();
    assert_eq!(&t[..16], &[0, 17, 17, 1, 1, 18, 35, 52, 2, 19, 36, 53, 3, 20, 37, 54]);
    for (i, c) in
        [(0, 0), (4095, 255), (0xF00, 240), (0x0F0, 63), (0x00F, 54), (0x888, 136), (1234, 76)]
    {
        assert_eq!(t[i], c, "closestrgb[{i}]");
    }
    assert_eq!(torgbv(&primaries(), true), [0, 255, 240, 54]);
}

#[test]
fn png_9_decodes_to_an_uncompressed_rgbv_image() {
    let png = codec::encode(&primaries(), Format::Png);
    let (code, out, err) = tool("png", &["-9"], &png);
    assert_eq!(code, 0, "{err}");
    let mut want = b"         m8           0           0           2           2 ".to_vec();
    want.extend_from_slice(&[0, 255, 240, 54]);
    assert_eq!(out, want);
    assert_eq!(&out[..11], b"         m8", "`png -9 x.png | head -c 11` is a chan string");
    let jpg_in = codec::encode(&primaries(), Format::Bmp);
    let (code, out, _) = tool("bmp", &["-9e"], &jpg_in);
    assert_eq!((code, &out[60..]), (0, &[0u8, 255, 240, 54][..]));
}

#[test]
fn true_colour_output_round_trips_through_topng() {
    let image = gradient(40, 30);
    let plan9 = codec::encode_plan9(&image);
    let (code, png, err) = tool("topng", &[], &plan9);
    assert_eq!(code, 0, "{err}");
    assert_eq!(&png[1..4], b"PNG");
    let (code, raw, _) = tool("png", &["-t9"], &png);
    assert_eq!(code, 0);
    assert_eq!(raw, plan9, "topng < plan9.img | png -t9 gives back the same image");

    let (code, compressed, _) = tool("png", &["-t"], &png);
    assert_eq!(code, 0);
    assert!(compressed.starts_with(b"compressed\n     r8g8b8 "));
    assert_eq!(codec::decode_plan9(&compressed).unwrap(), image);
}

#[test]
fn compressed_output_splits_into_blocks_and_decodes() {
    let image = gradient(200, 120);
    let png = codec::encode(&image, Format::Png);
    let (code, compressed, _) = tool("png", &["-t"], &png);
    assert_eq!(code, 0);
    assert!(compressed.len() > 6000, "several blocks");
    assert_eq!(codec::decode_plan9(&compressed).unwrap(), image);
    let mut stripes = Image::new(200, 120);
    for y in 0..120 {
        for x in 0..200 {
            stripes.set(
                x,
                y,
                if (x / 10 + y / 10) % 2 == 0 { Rgba::new(250, 0, 0) } else { Rgba::new(0, 0, 90) },
            );
        }
    }
    let (_, small, _) = tool("png", &["-t"], &codec::encode(&stripes, Format::Png));
    assert!(small.len() * 10 < 60 + 200 * 120 * 3, "{} bytes", small.len());
    assert_eq!(codec::decode_plan9(&small).unwrap(), stripes);
    let (code, cmap, _) = tool("png", &["-c"], &png);
    assert_eq!(code, 0);
    assert!(cmap.starts_with(b"compressed\n         m8 "));
    let file = r9_draw::imagefile::read_image(&cmap, 1 << 20).unwrap();
    assert_eq!(file.pixels, torgbv(&image, true), "the rgbv rows survive the block coder");
}

#[test]
fn alpha_is_kept_and_grey_is_forced_with_k() {
    let mut image = primaries();
    image.set(0, 0, Rgba::rgba(10, 20, 30, 128));
    let png = codec::encode(&image, Format::Png);
    let (_, out, _) = tool("png", &["-t9"], &png);
    assert_eq!(&out[..11], b"   r8g8b8a8");
    assert_eq!(&out[60..64], &[128, 30, 20, 10]);
    let (_, out, _) = tool("png", &["-k9"], &codec::encode(&primaries(), Format::Png));
    assert_eq!(&out[..11], b"         k8");
    assert_eq!(&out[60..], &[0, 255, 76, 29]);
}

#[test]
fn decoder_flags_follow_harvey() {
    let png = codec::encode(&primaries(), Format::Png);
    let (code, out, _) = tool("png", &["-d"], &png);
    assert_eq!((code, out.len()), (0, 0), "-d decodes without display or output");
    let (code, _, err) = tool("png", &["-x"], &png);
    assert_eq!(code, 1);
    assert!(err.contains("usage: png [-39cdekrtv]"));
    let (a, b) = (scratch("a.png", &png), scratch("b.png", &png));
    let (code, out, err) = tool("png", &["-9", &a, &b], &[]);
    assert_eq!(code, 0);
    assert_eq!(out.len(), 64);
    assert!(err.contains("exiting after one file"));
    let jpeg = codec::encode(&gradient(16, 16), Format::Jpeg);
    let (code, out, _) = tool("jpg", &["-9"], &jpeg);
    assert_eq!((code, out.len()), (0, 60 + 256));
    let (code, out, _) = tool("jpg", &["-J"], &jpeg);
    assert_eq!((code, out.len()), (0, 0));
}

#[test]
fn topng_writes_gamma_and_comment_chunks() {
    let plan9 = codec::encode_plan9(&primaries());
    let (code, png, _) = tool("topng", &["-c", "hello", "-g", "2.2"], &plan9);
    assert_eq!(code, 0);
    let find = |kind: &[u8]| png.windows(4).position(|w| w == kind).unwrap();
    assert!(find(b"gAMA") < find(b"IDAT"));
    let t = find(b"tEXt");
    assert_eq!(&png[t + 4..t + 17], b"Comment\0hello");
    let g = find(b"gAMA");
    assert_eq!(u32::from_be_bytes(png[g + 4..g + 8].try_into().unwrap()), 220000);
    assert_eq!(codec::decode(&png, Some(Format::Png)).unwrap(), primaries());
}

#[test]
fn toppm_writes_harveys_ascii_ppm() {
    let mut image = Image::new(2, 1);
    image.set(0, 0, Rgba::new(1, 2, 3));
    image.set(1, 0, Rgba::new(4, 5, 6));
    let plan9 = codec::encode_plan9(&image);
    let (code, out, _) = tool("toppm", &[], &plan9);
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(out).unwrap(), "P3\n2 1\n255\n1 2 3 4 5 6 \n");
    let path = scratch("two.bit", &plan9);
    let (_, out, _) = tool("toppm", &[&path], &[]);
    assert!(
        String::from_utf8(out)
            .unwrap()
            .starts_with(&format!("P3\n# Converted by Plan 9 from {path}\n2 1\n"))
    );
    let (_, out, _) = tool("toppm", &["-c", "hi"], &plan9);
    assert!(out.starts_with(b"P3\n# hi\n"));
    let row: Vec<u8> = (0..30).flat_map(|_| [200u8, 200, 200]).collect();
    let mut grey = Image::new(30, 1);
    for (x, _) in row.chunks(3).enumerate() {
        grey.set(x as u32, 0, Rgba::new(200, 200, 200));
    }
    let (_, out, _) = tool("toppm", &[], &codec::encode_plan9(&grey));
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("P2\n30 1\n255\n"));
    assert!(text.lines().skip(3).all(|l| l.len() <= 70));
}

#[test]
fn togif_and_toico_read_plan9_images() {
    let a = scratch("f1.bit", &codec::encode_plan9(&primaries()));
    let b = scratch("f2.bit", &codec::encode_plan9(&gradient(2, 2)));
    let (code, gif, err) = tool("togif", &["-d", "50", &a, "-d", "100", &b], &[]);
    assert_eq!(code, 0, "{err}");
    let anim = guitools::gif::decode_animation(&gif).unwrap();
    assert_eq!(anim.frames.len(), 2);
    let (code, ico, _) = tool("toico", &[&a, &b], &[]);
    assert_eq!(code, 0);
    assert_eq!(&ico[..6], &[0, 0, 1, 0, 2, 0]);
    let (code, ico, _) = tool("toico", &[], &codec::encode_plan9(&primaries()));
    assert_eq!(code, 0);
    assert_eq!(codec::decode(&ico, Some(Format::Ico)).unwrap(), primaries());
}
