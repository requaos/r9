//! Reproducibility, the `WINDOWS #64` refusal, and the CLI surface.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, UNIX_EPOCH};

use common::{
    Scratch, command, fixture, header_time, materialize, scan_blocks, sha256_hex, verify_trailer,
};
use port::paqfs::Paqfs;

fn run(scratch: &Scratch, args: &[&str]) -> std::process::Output {
    let mut command = command();
    command.args(args).current_dir(scratch.path());
    command.output().unwrap()
}

#[test]
fn fixed_mtime_makes_repeated_runs_byte_identical() {
    let scratch = Scratch::new("repro");
    let fixture = fixture();
    let tree = scratch.tree();
    materialize(&tree, &fixture);

    let first = scratch.path().join("a.paq");
    let second = scratch.path().join("b.paq");
    let third = scratch.path().join("c.paq");
    for (output, tag) in [(&first, "a"), (&second, "b")] {
        let result = run(
            &scratch,
            &["-b", "512", "--mtime", "1700000000", "-o", output.to_str().unwrap(), "tree"],
        );
        assert!(result.status.success(), "{tag}: {}", String::from_utf8_lossy(&result.stderr));
    }
    let first_bytes = fs::read(&first).unwrap();
    let second_bytes = fs::read(&second).unwrap();
    assert_eq!(first_bytes, second_bytes, "same inputs, same bytes");
    assert_eq!(sha256_hex(&first_bytes), sha256_hex(&second_bytes));
    assert_eq!(header_time(&first_bytes), 1_700_000_000);
    verify_trailer(&first_bytes);

    let fs_image = Paqfs::open_image(&first_bytes).unwrap();
    let hello = fs_image.walk("hello.txt").unwrap();
    assert_eq!(hello.mtime, 1_700_000_000);

    // A staging-file mtime change must not leak into a --mtime bake.
    let hello_path = tree.join("hello.txt");
    let file = fs::File::options().write(true).open(&hello_path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_234_567_890)).unwrap();
    drop(file);
    let result = run(
        &scratch,
        &["-b", "512", "--mtime", "1700000000", "-o", third.to_str().unwrap(), "tree"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read(&third).unwrap(), first_bytes, "pinned mtimes ignore staging times");
}

#[test]
fn source_date_epoch_pins_header_and_entries() {
    let scratch = Scratch::new("sde");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let output = scratch.path().join("sde.paq");
    let result = {
        let mut command = command();
        command
            .env("SOURCE_DATE_EPOCH", "1600000000")
            .args(["-b", "512", "-o", output.to_str().unwrap(), "tree"])
            .current_dir(scratch.path())
            .output()
            .unwrap()
    };
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let image = fs::read(&output).unwrap();
    assert_eq!(header_time(&image), 1_600_000_000);
    let fs_image = Paqfs::open_image(&image).unwrap();
    let root = fs_image.root_dir().unwrap();
    assert_eq!(root.mtime, 1_600_000_000);
    assert_eq!(fs_image.walk("bin/tool").unwrap().mtime, 1_600_000_000);
}

#[test]
fn kerndate_pins_the_header_while_entries_follow_source_date_epoch() {
    let scratch = Scratch::new("precedence");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let output = scratch.path().join("k.paq");
    let result = {
        let mut command = command();
        command
            .env("KERNDATE", "1500000000")
            .env("SOURCE_DATE_EPOCH", "1600000000")
            .args(["-b", "512", "-o", output.to_str().unwrap(), "tree"])
            .current_dir(scratch.path())
            .output()
            .unwrap()
    };
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let image = fs::read(&output).unwrap();
    assert_eq!(header_time(&image), 1_500_000_000, "KERNDATE keeps the r9 bake seam");
    let fs_image = Paqfs::open_image(&image).unwrap();
    assert_eq!(fs_image.root_dir().unwrap().mtime, 1_600_000_000);

    let output = scratch.path().join("m.paq");
    let result = {
        let mut command = command();
        command
            .env("KERNDATE", "1500000000")
            .env("SOURCE_DATE_EPOCH", "1600000000")
            .args(["--mtime", "1700000000", "-b", "512", "-o", output.to_str().unwrap(), "tree"])
            .current_dir(scratch.path())
            .output()
            .unwrap()
    };
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let image = fs::read(&output).unwrap();
    assert_eq!(header_time(&image), 1_700_000_000, "--mtime wins");
    let fs_image = Paqfs::open_image(&image).unwrap();
    assert_eq!(fs_image.walk("hello.txt").unwrap().mtime, 1_700_000_000);
}

#[test]
fn an_oversized_file_is_refused_not_dropped() {
    let scratch = Scratch::new("oversize");
    let tree = scratch.tree();
    fs::create_dir_all(&tree).unwrap();
    let big = common::noise(65_537, 0xB16);
    fs::write(tree.join("too-big.bin"), &big).unwrap();
    fs::write(tree.join("small.txt"), b"still here\n").unwrap();
    let output = scratch.path().join("oversize.paq");

    let result = run(&scratch, &["-b", "512", "-o", output.to_str().unwrap(), "tree"]);
    assert!(!result.status.success(), "an oversized member must not exit 0");
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("too-big.bin"), "{stderr}");
    assert!(stderr.contains("65537"), "{stderr}");
    assert!(stderr.contains("65536"), "{stderr}");
    assert!(stderr.contains("exceeds"), "{stderr}");
    assert!(!output.exists(), "a failed bake leaves no plausible partial .paq");

    // The cap itself is inclusive: 128 blocks of 512 bytes is 65536 bytes.
    fs::remove_file(tree.join("too-big.bin")).unwrap();
    fs::write(tree.join("exact.bin"), common::noise(65_536, 0xE7AC)).unwrap();
    let result = run(&scratch, &["-b", "512", "-o", output.to_str().unwrap(), "tree"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let image = fs::read(&output).unwrap();
    let fs_image = Paqfs::open_image(&image).unwrap();
    let exact = fs_image.walk("exact.bin").unwrap();
    assert_eq!(exact.length, 65_536);
    let mut data = vec![0u8; exact.length as usize];
    assert_eq!(fs_image.read_at(&exact, 0, &mut data).unwrap(), data.len());
    assert_eq!(data, common::noise(65_536, 0xE7AC));
    scan_blocks(&image);
}

#[test]
fn an_oversized_directory_is_refused_loudly() {
    let scratch = Scratch::new("bigdir");
    let tree = scratch.tree();
    let huge = tree.join("huge");
    fs::create_dir_all(&huge).unwrap();
    for index in 0..2000 {
        fs::write(huge.join(format!("e{index:04}")), b"").unwrap();
    }
    let output = scratch.path().join("bigdir.paq");
    let result = run(&scratch, &["-b", "512", "-o", output.to_str().unwrap(), "tree"]);
    assert!(!result.status.success(), "an oversized directory must not exit 0");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("huge"), "{stderr}");
    assert!(stderr.contains("dir blocks"), "{stderr}");
    assert!(!output.exists());
}

#[test]
fn the_label_and_uncompressed_flags_are_honored() {
    let scratch = Scratch::new("flags");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let output = scratch.path().join("flags.paq");
    let result =
        run(&scratch, &["-u", "-l", "boot", "-b", "512", "-o", output.to_str().unwrap(), "tree"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let image = fs::read(&output).unwrap();
    assert!(scan_blocks(&image).iter().all(|&(_, encoding)| encoding == 0));
    let archive = paqfs::image::Archive::open(image).unwrap();
    assert_eq!(&archive.label()[..4], b"boot");
    assert!(archive.label()[4..].iter().all(|&byte| byte == 0));
}

#[test]
fn output_defaults_to_stdout() {
    let scratch = Scratch::new("stdout");
    let fixture = fixture();
    materialize(&scratch.tree(), &fixture);
    let result = run(&scratch, &["-b", "512", "--mtime", "1700000000", "tree"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(result.stderr.is_empty());
    let image = result.stdout;
    verify_trailer(&image);
    assert_eq!(header_time(&image), 1_700_000_000);
    let fs_image = Paqfs::open_image(&image).unwrap();
    let hello = fs_image.walk("hello.txt").unwrap();
    let mut data = vec![0u8; hello.length as usize];
    assert_eq!(fs_image.read_at(&hello, 0, &mut data).unwrap(), data.len());
    assert_eq!(data, fs::read(scratch.tree().join("hello.txt")).unwrap());
}

#[test]
fn bad_arguments_fail_with_nonzero_exit() {
    let scratch = Scratch::new("badargs");
    let tree = scratch.tree();
    fs::create_dir_all(&tree).unwrap();
    fs::set_permissions(&tree, fs::Permissions::from_mode(0o755)).unwrap();
    for args in [
        vec!["-b", "511", "-o", "x.paq", "tree"],
        vec!["-b", "65536", "-o", "x.paq", "tree"],
        vec!["-z"],
        vec!["--mtime", "nope"],
    ] {
        let result = run(&scratch, &args);
        assert!(!result.status.success(), "{args:?} must fail");
        assert_eq!(result.status.code(), Some(2), "{args:?}");
    }
    let result = run(&scratch, &["-o", scratch.path().join("x.paq").to_str().unwrap(), "missing"]);
    assert!(!result.status.success());
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("missing"), "{stderr}");
}
