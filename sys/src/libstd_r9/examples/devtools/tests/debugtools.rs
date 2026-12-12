mod common;

use common::{TempDir, elf64};
use devtools::debug::acid::Debugger;
use devtools::debug::git::Repo;
use devtools::debug::hoc::Hoc;
use devtools::debug::iostats;
use devtools::debug::snap::{Segment, SnapProc, Snapshot};

fn run(tool: &str, args: &[&str]) -> (i32, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = devtools::run_with(tool, &args, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn hoc_runs_recursive_fibonacci_and_factorial() {
    let mut hoc = Hoc::new();
    let output = hoc
        .run(
            "func fact(n) { if (n <= 1) return 1; return n * fact(n-1); }\n\
             func fib(n) { if (n < 2) return n; return fib(n-1) + fib(n-2); }\n\
             print fact(10), fib(10);\n",
        )
        .unwrap();
    assert_eq!(output, vec!["3628800\t55"]);
    assert_eq!(format!("{:.0}", hoc.globals()["PI"]), "3");
}

#[test]
fn hoc_can_be_driven_as_a_cli() {
    let dir = TempDir::new("hoc");
    let program = dir.write("prog.hoc", b"x = 2^10; print x;\n");
    let (code, out, err) = run("hoc", &[program.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "1024");
}

fn snapshot() -> Snapshot {
    let mut proc = SnapProc { pid: 42, ..SnapProc::default() };
    proc.data.insert("regs".to_string(), b"pc 0x401000\nsp 0x700000\n".to_vec());
    proc.data.insert("status".to_string(), b"Running\n".to_vec());
    let mut first = Vec::new();
    first.extend_from_slice(&0x700100u64.to_le_bytes());
    first.extend_from_slice(&0x401040u64.to_le_bytes());
    let mut second = Vec::new();
    second.extend_from_slice(&0u64.to_le_bytes());
    second.extend_from_slice(&0x401060u64.to_le_bytes());
    proc.mem.push(Segment::from_bytes(0x700000, &first));
    proc.mem.push(Segment::from_bytes(0x700100, &second));
    let mut snap = Snapshot::new("process snapshot 0 gre@r9 amd64 0 \"r9\"");
    snap.procs.push(proc);
    snap
}

#[test]
fn acid_and_db_symbolize_a_snapshot_and_walk_the_stack() {
    let dir = TempDir::new("acid");
    let binary = dir.write("prog", &elf64());
    let mut debugger = Debugger::new(binary.to_str().unwrap(), snapshot(), false).unwrap();
    let lookup = debugger.command("lookup helper").unwrap();
    assert_eq!(lookup, vec!["helper T 0x401040"]);
    let at = debugger.command("at 0x401050").unwrap();
    assert!(at[0].contains("helper+0x10"), "{at:?}");
    let frames = debugger.command("bt").unwrap();
    assert!(frames[0].contains("main"), "{frames:?}");
    assert!(frames[1].contains("helper"), "{frames:?}");
    assert!(frames[2].contains("local"), "{frames:?}");
    let dump = debugger.command("mem 0x700000 8").unwrap();
    assert!(dump[0].contains("00 01 70"), "{dump:?}");
    let mut db = Debugger::new(binary.to_str().unwrap(), snapshot(), true).unwrap();
    assert!(db.command("bt").unwrap().len() >= 3);
}

#[test]
fn acid_cli_accepts_a_snapshot_and_commands() {
    let dir = TempDir::new("acid-cli");
    let binary = dir.write("prog", &elf64());
    let snap_bytes = snapshot().write();
    let snap = dir.write("prog.snap", &snap_bytes);
    let (code, out, err) =
        run("acid", &["-s", snap.to_str().unwrap(), "-c", "bt", binary.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("main"), "{out}");
    assert!(out.contains("helper"), "{out}");
}

#[test]
fn rdbfs_serves_memory_and_process_files_over_9p() {
    fn encoded(message: &r9_9p::Msg) -> Vec<u8> {
        let mut buf = vec![0u8; 8192];
        let n = message.encode_into(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }
    let requests = [
        r9_9p::Msg::Tversion { tag: 0, msize: 8192, version: b"9P2000".to_vec() },
        r9_9p::Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: r9_9p::NOFID,
            uname: b"none".to_vec(),
            aname: b"".to_vec(),
        },
        r9_9p::Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"mem".to_vec()] },
        r9_9p::Msg::Topen { tag: 3, fid: 1, mode: 0 },
        r9_9p::Msg::Tread { tag: 4, fid: 1, offset: 0, count: 4 },
        r9_9p::Msg::Tclunk { tag: 5, fid: 1 },
    ];
    let input_data: Vec<u8> = requests.iter().flat_map(encoded).collect();
    let mut input = std::io::Cursor::new(input_data);
    let mut output = Vec::new();
    devtools::debug::prof::serve_9p(snapshot(), &mut input, &mut output).unwrap();
    let mut cursor = std::io::Cursor::new(output);
    let mut reply = None;
    while let Some(bytes) = r9_9p::read_message(&mut cursor, 8192).unwrap() {
        let (message, _) = r9_9p::Msg::decode(&bytes).unwrap();
        if let r9_9p::Msg::Rread { data, .. } = message {
            reply = Some(data);
        }
    }
    assert_eq!(reply, Some(vec![0, 1, 0x70, 0]));
}

#[test]
fn iostats_counts_a_real_9p_conversation() {
    fn encoded(message: &r9_9p::Msg) -> Vec<u8> {
        let mut buf = vec![0u8; 8192];
        let n = message.encode_into(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }
    let qid = r9_9p::Qid::new(0, 0, 1);
    let requests = [
        r9_9p::Msg::Tversion { tag: 0, msize: 8192, version: b"9P2000".to_vec() },
        r9_9p::Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: r9_9p::NOFID,
            uname: b"none".to_vec(),
            aname: b"".to_vec(),
        },
        r9_9p::Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"mem".to_vec()] },
        r9_9p::Msg::Topen { tag: 3, fid: 2, mode: 0 },
        r9_9p::Msg::Tread { tag: 4, fid: 2, offset: 0, count: 4 },
        r9_9p::Msg::Tclunk { tag: 5, fid: 2 },
    ];
    let replies = [
        r9_9p::Msg::Rversion { tag: 0, msize: 8192, version: b"9P2000".to_vec() },
        r9_9p::Msg::Rattach { tag: 1, qid },
        r9_9p::Msg::Rwalk { tag: 2, wqid: vec![qid] },
        r9_9p::Msg::Ropen { tag: 3, qid, iounit: 0 },
        r9_9p::Msg::Rread { tag: 4, data: vec![1, 2, 3, 4] },
        r9_9p::Msg::Rclunk { tag: 5 },
    ];
    let client_in_data: Vec<u8> = requests.iter().flat_map(encoded).collect();
    let server_in_data: Vec<u8> = replies.iter().flat_map(encoded).collect();
    let mut client_in = std::io::Cursor::new(client_in_data);
    let mut client_out = Vec::new();
    let mut server_in = std::io::Cursor::new(server_in_data);
    let mut server_out = Vec::new();
    let stats =
        iostats::pump(&mut client_in, &mut client_out, &mut server_in, &mut server_out, None)
            .unwrap();
    assert_eq!(stats.requests, 6);
    assert_eq!(stats.replies, 6);
    assert_eq!(stats.ops[&100].requests, 1);
    assert_eq!(stats.ops[&104].requests, 1);
    assert_eq!(stats.ops[&110].requests, 1);
    assert_eq!(stats.ops[&116].requests, 1);
    assert!(stats.reply_bytes > 0);
    let report = stats.report().join("\n");
    assert!(report.contains("Tread"));
}

#[test]
fn git_round_trip_init_add_commit_log_diff_branch_checkout() {
    let dir = TempDir::new("git");
    let repo = Repo::init(&dir.path).unwrap();
    dir.write("a.txt", b"hello\n");
    repo.add(&["a.txt".to_string()]).unwrap();
    let first = repo.commit("first commit").unwrap();
    assert_eq!(first.len(), 40);
    assert!(repo.read_object(&first).is_ok());
    let log = repo.log().unwrap().join("\n");
    assert!(log.contains("first commit"), "{log}");
    assert!(log.contains("Author: r9"), "{log}");

    dir.write("a.txt", b"hello again\n");
    let status = repo.status().unwrap().join("\n");
    assert!(status.contains("modified"), "{status}");
    let diff = repo.diff(None).unwrap().join("\n");
    assert!(diff.contains("-hello"), "{diff}");
    assert!(diff.contains("+hello again"), "{diff}");

    repo.add(&["a.txt".to_string()]).unwrap();
    let second = repo.commit("second commit").unwrap();
    let log = repo.log().unwrap().join("\n");
    assert!(log.contains("second commit"), "{log}");
    assert!(log.contains(&first), "the parent is in the walk: {log}");
    assert_ne!(first, second);

    let root = dir.path.to_string_lossy().into_owned();
    let (code, out, err) = run("git", &["-C", &root, "branch", "feature"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.is_empty());
    let (code, out, _) = run("git", &["-C", &root, "branch"]);
    assert_eq!(code, 0);
    assert!(out.contains("* main"), "{out}");
    assert!(out.contains("feature"), "{out}");
    repo.checkout("feature").unwrap();
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"hello again\n");
    let (code, out, err) = run("git", &["-C", &root, "log"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("second commit"), "{out}");
}

#[test]
fn git_cli_hash_object_and_cat_file() {
    let dir = TempDir::new("git-cli");
    let _repo = Repo::init(&dir.path).unwrap();
    dir.write("b.txt", b"content\n");
    let root = dir.path.to_string_lossy().into_owned();
    let (code, out, err) = run("git", &["-C", &root, "hash-object", "-w", "b.txt"]);
    assert_eq!(code, 0, "{err}");
    let sha = out.trim().to_string();
    assert_eq!(sha.len(), 40);
    let (code, out, err) = run("git", &["-C", &root, "cat-file", "-t", &sha]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "blob");
    let (code, out, _) = run("git", &["-C", &root, "cat-file", "-p", &sha]);
    assert_eq!(code, 0);
    assert_eq!(out, "content\n");
}
