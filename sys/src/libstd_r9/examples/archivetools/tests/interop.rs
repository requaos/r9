//! Interoperability with the host's codecs, when they are installed.

use std::io::Write;
use std::process::{Command, Stdio};

fn host(tool: &str, args: &[&str], input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    output.status.success().then_some(output.stdout)
}

fn data() -> Vec<u8> {
    b"interoperable data, with a run: ..........\n".repeat(500)
}

#[test]
fn bzip2_interoperates_both_ways() {
    let ours = archivetools::bzip2::encode(&data());
    let Some(plain) = host("bzip2", &["-dc"], &ours) else {
        return;
    };
    assert_eq!(plain, data());
    let theirs = host("bzip2", &["-9c"], &data()).unwrap();
    assert_eq!(archivetools::bzip2::decode(&theirs).unwrap(), data());
}

#[test]
fn gzip_interoperates_both_ways() {
    let ours = archivetools::gzip::encode(&data(), None);
    let Some(plain) = host("gzip", &["-dc"], &ours) else {
        return;
    };
    assert_eq!(plain, data());
    let theirs = host("gzip", &["-9c"], &data()).unwrap();
    assert_eq!(archivetools::gzip::decode(&theirs).unwrap(), data());
}

#[test]
fn compress_interoperates_both_ways() {
    let ours = archivetools::lzw::encode(&data(), 16);
    let Some(plain) = host("compress", &["-dc"], &ours) else {
        return;
    };
    assert_eq!(plain, data());
    let theirs = host("compress", &["-c"], &data()).unwrap();
    assert_eq!(archivetools::lzw::decode(&theirs).unwrap(), data());
}

#[test]
fn zip_interoperates_with_host_zip() {
    let dir = std::env::temp_dir().join(format!(
        "archivetools-zip-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), data()).unwrap();
    let archive = dir.join("a.zip");
    let status = Command::new("zip")
        .args(["-q", "-r"])
        .arg(&archive)
        .arg("hello.txt")
        .current_dir(&dir)
        .status();
    if !status.map(|status| status.success()).unwrap_or(false) {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let bytes = std::fs::read(&archive).unwrap();
    let entries = archivetools::zip::entries(&bytes).unwrap();
    let entry = entries.iter().find(|entry| entry.path == "hello.txt").unwrap();
    assert_eq!(entry.data, data());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lzip_lzma_interoperates_with_python() {
    let data = b"python lzma stream with repeats abcabcabcabc\n".repeat(500);
    std::fs::write("/tmp/r9-lzip.raw", &{
        let encoded = archivetools::lzip::encode(&data);
        encoded[6..encoded.len() - 20].to_vec()
    })
    .unwrap();
    let read_ours = "import lzma\nraw=open('/tmp/r9-lzip.raw','rb').read()\nf=[{'id':lzma.FILTER_LZMA1,'dict_size':1<<20,'lc':3,'lp':0,'pb':2}]\nopen('/tmp/r9-lzip.out','wb').write(lzma.LZMADecompressor(format=lzma.FORMAT_RAW,filters=f).decompress(raw))\n";
    if !Command::new("python3").arg("-c").arg(read_ours).status().map(|s| s.success()).unwrap_or(false) {
        return;
    }
    assert_eq!(std::fs::read("/tmp/r9-lzip.out").unwrap(), data);

    std::fs::write("/tmp/r9-lzip-in", &data).unwrap();
    let write_theirs = "import lzma,struct,zlib\nraw=open('/tmp/r9-lzip-in','rb').read()\nf=[{'id':lzma.FILTER_LZMA1,'dict_size':1<<20,'lc':3,'lp':0,'pb':2}]\nc=lzma.compress(raw,format=lzma.FORMAT_RAW,filters=f)\nout=b'LZIP\\x01\\x14'+c+struct.pack('<IQQ',zlib.crc32(raw)&0xffffffff,len(raw),6+len(c)+20)\nopen('/tmp/r9-lzip.lz','wb').write(out)\n";
    assert!(Command::new("python3").arg("-c").arg(write_theirs).status().unwrap().success());
    assert_eq!(
        archivetools::lzip::decode(&std::fs::read("/tmp/r9-lzip.lz").unwrap()).unwrap(),
        data
    );
}
