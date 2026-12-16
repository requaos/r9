//! mp3dec writes Harvey's /dev/audio PCM; mp3enc refuses instead of
//! writing silence.

use games::audio::{decode_stereo, stereo_bytes};
use games::tools::run;

// ISO/IEC 11172-4 conformance bitstream (CC0 via minimp3's test vectors).
const LAYER3: &[u8] = include_bytes!("data/ILL2_layer3.bit");

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("games-audio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn samples(pcm: &[u8]) -> Vec<i16> {
    pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

#[test]
fn mp3dec_o_writes_16_bit_stereo_pcm() {
    let input = scratch("ill2.mp3");
    let output = scratch("ill2.pcm");
    std::fs::write(&input, LAYER3).unwrap();
    let args = ["-o".to_string(), output.display().to_string(), input.display().to_string()];
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(run("mp3dec", &args, &mut &b""[..], &mut out, &mut err), 0);
    assert!(out.is_empty(), "nothing but PCM, and that goes to the file");
    assert_eq!(String::from_utf8_lossy(&err), "warning: audio sample rate is 48000 Hz\n");

    let pcm = std::fs::read(&output).unwrap();
    assert_eq!(pcm.len(), 10 * 1152 * 4, "10 frames of 1152 stereo 16-bit samples");
    let s = samples(&pcm);
    assert!(s.iter().any(|v| *v != 0));
    let peak = s.iter().map(|v| v.unsigned_abs()).max().unwrap();
    assert!(peak > 1000, "real audio, not silence: peak {peak}");
    let left: i64 = s.iter().step_by(2).map(|v| i64::from(*v).abs()).sum();
    let right: i64 = s.iter().skip(1).step_by(2).map(|v| i64::from(*v).abs()).sum();
    assert!(left > 0 && right > 0);

    let mut direct = Vec::new();
    let mut rates = Vec::new();
    let info = decode_stereo(LAYER3, &mut direct, |r| rates.push(r)).unwrap();
    assert_eq!(direct, pcm);
    assert_eq!(rates, [48000]);
    assert_eq!((info.frames, info.samples, info.channels), (10, 11520, 2));
}

#[test]
fn mp3dec_reads_standard_input() {
    let output = scratch("stdin.pcm");
    let args = ["-o".to_string(), output.display().to_string()];
    let (mut out, mut err) = (Vec::new(), Vec::new());
    assert_eq!(run("mp3dec", &args, &mut &LAYER3[..], &mut out, &mut err), 0);
    assert_eq!(std::fs::read(&output).unwrap().len(), 46080);
    assert_eq!(run("mp3dec", &["-x".to_string()], &mut &b""[..], &mut out, &mut err), 1);
}

#[test]
fn mono_is_stereoized() {
    let mut bytes = Vec::new();
    stereo_bytes(&[1, -2, 3], 1, 3, &mut bytes);
    assert_eq!(samples(&bytes), [1, 1, -2, -2, 3, 3]);
    stereo_bytes(&[1, 2, 3, 4], 2, 2, &mut bytes);
    assert_eq!(samples(&bytes), [1, 2, 3, 4]);
}

#[test]
fn mp3enc_refuses_rather_than_writing_silence() {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let wav = b"RIFF\x24\0\0\0WAVEfmt ";
    assert_eq!(run("mp3enc", &[], &mut &wav[..], &mut out, &mut err), 1);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("no MPEG audio encoder"));
}
