//! The command-line faces of the auth, aux and USB tools.

#![allow(unexpected_cfgs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};

use crate::clog;
use crate::consolefs::ConsoleFs;
use crate::cron::{ProcessExecutor, Scheduler, SystemClock, mkcmd, parse_cron};
use crate::disksim::DiskSim;
use crate::flashfs::{FlashFs, FlashImage};
use crate::gpsfs::GpsFs;
use crate::misc::{
    MouseDecoder, StatusBar, copy_lines, data2s, depend_rule, dependencies, html_sanitize,
    rdwr_once,
};
use crate::mklatinkbd::ComposeTable;
use crate::msexceltables::parse_biff;
use crate::mswordstrings;
use crate::newns::Namespace;
use crate::ninep::NinepCon;
use crate::olefs::OleFs;
use crate::portmap::{Client as PortmapClient, IPPROTO_TCP, IPPROTO_UDP, Mapping, Transport};
use crate::searchfs::SearchFs;
use crate::secstore::{SecStore, StreamChannel};
use crate::stub::StubFs;
use crate::timesync::{
    Client as TimeClient, EpochSink, FileSink, Sync, SystemClock as TimeClock, UdpTransport,
};
use crate::usb::audio::{parse_uac1, parse_uac2};
use crate::usb::disk::{CBW_SIGNATURE, CSW_SIGNATURE, Cbw, Csw};
use crate::usb::ether::Frame;
use crate::usb::kb::{Keyboard, KeyboardReport, MouseReport};
use crate::usb::print::PortStatus;
use crate::usb::serial::{LineCoding, ftdi_divisor};
use crate::usb::usbd::{DeviceDescriptor, HubDescriptor};
use crate::util::now_unix;

#[derive(Debug, Default)]
struct Flags {
    values: BTreeMap<char, String>,
    toggles: BTreeSet<char>,
    rest: Vec<String>,
}

impl Flags {
    fn value(&self, flag: char) -> Option<&str> {
        self.values.get(&flag).map(String::as_str)
    }

    fn toggle(&self, flag: char) -> bool {
        self.toggles.contains(&flag)
    }
}

fn parse_flags(tool: &str, args: &[String], values: &str, toggles: &str) -> Result<Flags, i32> {
    let mut flags = Flags::default();
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        at += 1;
        if arg == "--" {
            flags.rest.extend(args[at..].iter().cloned());
            break;
        }
        if arg == "-h" || arg == "--help" {
            usage(tool);
            return Err(0);
        }
        if let Some(rest) = arg.strip_prefix('-')
            && !rest.is_empty()
        {
            let mut chars = rest.chars();
            let Some(flag) = chars.next() else {
                flags.rest.push(arg.clone());
                continue;
            };
            let attached: String = chars.collect();
            if toggles.contains(flag) {
                flags.toggles.insert(flag);
                if !attached.is_empty() {
                    flags.rest.push(format!("-{attached}"));
                }
                continue;
            }
            if !values.contains(flag) {
                eprintln!("{tool}: unknown flag -{flag}");
                return Err(2);
            }
            let value = if attached.is_empty() {
                let Some(value) = args.get(at) else {
                    eprintln!("{tool}: -{flag} needs an argument");
                    return Err(2);
                };
                at += 1;
                value.clone()
            } else {
                attached
            };
            flags.values.insert(flag, value);
            continue;
        }
        flags.rest.push(arg.clone());
    }
    Ok(flags)
}

fn usage(tool: &str) {
    let text = match tool {
        "cron" => "cron [-f file] [-u user] [-n] [-o]",
        "newns" => "newns [-ad] [-n namespace] [cmd [args...]]",
        "secstore" => "secstore -s host -u user -P pass -n name (-w|-g|-l|-d)",
        "secstored" => "secstored [-r root] [-b port]",
        "9pcon" => "9pcon -a host:port -d domain -n aname -N nodeid [-k keyspec] [-u uname] [-c command]",
        "clog" => "clog console logfile",
        "consolefs" => "consolefs [console ...]",
        "data2s" => "data2s name",
        "depend" => "depend [-t target] file ...",
        "disksim" => "disksim [-c capacity]",
        "flashfs" => "flashfs -i image",
        "mkflashfs" => "mkflashfs -o image directory",
        "getflags" => "getflags [argument ...]",
        "gpsfs" => "gpsfs [-f nmea] [-t]",
        "htmlsanitize" => "htmlsanitize [file]",
        "lines" => "lines [file ...]",
        "mklatinkbd" => "mklatinkbd [-r] [file]",
        "mouse" => "mouse [-f device]",
        "msexceltables" => "msexceltables [file]",
        "mswordstrings" => "mswordstrings [-n minimum] [file]",
        "olefs" => "olefs -f file",
        "portmap" => "portmap -s host null|dump|getport prog vers proto",
        "rdwr" => "rdwr [-w text] file",
        "reboot" => "reboot [-f path]",
        "searchfs" => "searchfs [-d directory] [file ...]",
        "statusbar" => "statusbar -t total -d done -s started -n now [-w width]",
        "stub" => "stub [-D] name",
        "timesync" => "timesync -s server [-f sink] [-n]",
        "zero" => "zero [file]",
        "usbd" => "usbd [-d descriptor-file]",
        "disk" => "disk [-t]",
        "kb" => "kb [-f report-file]",
        "serial" => "serial [-c baud]",
        "ether" => "ether [-f frame-file]",
        "audio" => "audio [-f descriptor-file]",
        "print" => "print [-s status]",
        _ => "",
    };
    println!("usage: {text}");
}

fn read_stdin() -> Result<Vec<u8>, i32> {
    let mut data = Vec::new();
    if let Err(error) = io::stdin().read_to_end(&mut data) {
        eprintln!("read: {error}");
        return Err(1);
    }
    Ok(data)
}

fn read_input(path: Option<&str>) -> Result<Vec<u8>, i32> {
    match path {
        Some(path) => fs::read(path).map_err(|error| {
            eprintln!("{path}: {error}");
            1
        }),
        None => read_stdin(),
    }
}

fn read_text(path: Option<&str>) -> Result<String, i32> {
    match path {
        Some(path) => fs::read_to_string(path).map_err(|error| {
            eprintln!("{path}: {error}");
            1
        }),
        None => {
            let data = read_stdin()?;
            Ok(String::from_utf8_lossy(&data).into_owned())
        }
    }
}

/// Run a tool.
pub fn dispatch(tool: &str, args: &[String]) -> i32 {
    match tool {
        "cron" => cron(args),
        "newns" => newns(args),
        "secstore" => secstore(args, false),
        "secstored" => secstore(args, true),
        "9pcon" => ninep_con(args),
        "clog" => clog_cli(args),
        "consolefs" => consolefs(args),
        "data2s" => data2s_cli(args),
        "depend" => depend(args),
        "disksim" => disksim(args),
        "flashfs" => flashfs(args),
        "mkflashfs" => mkflashfs(args),
        "getflags" => getflags(args),
        "gpsfs" => gpsfs(args),
        "htmlsanitize" => htmlsanitize(args),
        "lines" => lines(args),
        "mklatinkbd" => mklatinkbd(args),
        "mouse" => mouse(args),
        "msexceltables" => msexceltables(args),
        "mswordstrings" => mswordstrings_cli(args),
        "olefs" => olefs(args),
        "portmap" => portmap(args),
        "rdwr" => rdwr(args),
        "reboot" => reboot_cli(args),
        "searchfs" => searchfs(args),
        "statusbar" => statusbar(args),
        "stub" => stub(args),
        "timesync" => timesync(args),
        "zero" => zero(args),
        "usbd" => usbd(args),
        "disk" => disk(args),
        "kb" => kb(args),
        "serial" => serial(args),
        "ether" => ether(args),
        "audio" => audio(args),
        "print" => print(args),
        other => {
            eprintln!("auxtools: unknown tool {other}");
            2
        }
    }
}

fn serve<H: r9_9p::Handler>(handler: &mut H) -> i32 {
    let mut conn = Stdio;
    serve_stream(&mut conn, handler)
}

fn serve_stream<S: Read + Write, H: r9_9p::Handler>(conn: &mut S, handler: &mut H) -> i32 {
    match r9_9p::serve(conn, handler) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("9p: {error}");
            1
        }
    }
}

struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}

fn cron(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("cron", args, "fu", "ndoh") else { return 2 };
    let user = flags.value('u').unwrap_or("glenda");
    let path = flags
        .value('f')
        .map(PathBuf::from)
        .or_else(|| flags.rest.first().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(format!("/cron/{user}/cron")));
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("cron: {path:?}: {error}");
            return 1;
        }
    };
    let (jobs, errors) = parse_cron(&text);
    for error in &errors {
        eprintln!("cron: line {}: {}", error.line, error.reason);
    }
    if flags.toggle('n') {
        for job in jobs {
            println!(
                "{} {} {}",
                job.line,
                job.host,
                mkcmd(&job.command, 8192).unwrap_or(job.command)
            );
        }
        return if errors.is_empty() { 0 } else { 1 };
    }
    let mut scheduler = Scheduler::new(SystemClock, ProcessExecutor::default());
    scheduler.set_user(user, &text);
    loop {
        for fired in scheduler.tick() {
            println!(
                "{} {} {}",
                crate::util::format_ctime(fired.minute),
                fired.user,
                fired.job.command
            );
        }
        if !flags.toggle('d') {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
    0
}

fn newns(args: &[String]) -> i32 {
    crate::newns::main(args)
}

fn secstore(args: &[String], force_server: bool) -> i32 {
    let Ok(flags) = parse_flags("secstore", args, "srbuPn", "Swgldh") else { return 2 };
    if force_server || flags.toggle('S') {
        return secstored(&flags);
    }
    let Some(server) = flags.value('s') else {
        eprintln!("secstore: -s host required (or -S for the server)");
        return 2;
    };
    let user = flags.value('u').unwrap_or("glenda");
    let passphrase = flags
        .value('P')
        .map(str::to_owned)
        .or_else(|| std::env::var("R9_SECSTORE_PASS").ok())
        .unwrap_or_default();
    let name = flags.value('n').unwrap_or("default");
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:5356") };
    let stream = match TcpStream::connect(&address) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("secstore: {address}: {error}");
            return 1;
        }
    };
    let mut client = SecStore::new(StreamChannel { stream }, user);
    if flags.toggle('w') {
        let secret = match read_stdin() {
            Ok(secret) => secret,
            Err(code) => return code,
        };
        return match client.put(name, passphrase.as_bytes(), &secret) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("secstore: {error}");
                1
            }
        };
    }
    if flags.toggle('g') {
        return match client.get(name, passphrase.as_bytes()) {
            Ok(secret) => {
                let _ = io::stdout().lock().write_all(&secret);
                0
            }
            Err(error) => {
                eprintln!("secstore: {error}");
                1
            }
        };
    }
    if flags.toggle('d') {
        return match client.remove(name) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("secstore: {error}");
                1
            }
        };
    }
    match client.list() {
        Ok(names) => {
            for name in names {
                println!("{name}");
            }
            0
        }
        Err(error) => {
            eprintln!("secstore: {error}");
            1
        }
    }
}

/// Harvey secstored proves each caller with PAK (secstored.c dologin)
/// before serving it; r9 has no PAK, so it refuses to listen at all.
pub const SECSTORED_REFUSAL: &str =
    "secstored: refusing to serve: PAK authentication (secstored.c dologin) is not implemented in r9";

fn secstored(_flags: &Flags) -> i32 {
    eprintln!("{SECSTORED_REFUSAL}");
    1
}

fn ninep_con(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("9pcon", args, "acdnukN", "h") else { return 2 };
    let Some(address) = flags.value('a') else {
        eprintln!("9pcon: -a host:port required");
        return 2;
    };
    let Some(domain) = flags.value('d') else {
        eprintln!("9pcon: -d auth domain required (9P2000.aead over meshsession)");
        return 2;
    };
    let Some(aname) = flags.value('n') else {
        eprintln!("9pcon: -n service aname required");
        return 2;
    };
    let uname = flags
        .value('u')
        .map(str::to_string)
        .unwrap_or_else(meshsession::local_user);
    let keyspec = flags.value('k').unwrap_or("");
    if keyspec.bytes().any(|b| b.is_ascii_control()) {
        eprintln!("9pcon: keyspec contains control characters");
        return 2;
    }
    let expected_text = match flags.value('N') {
        Some(value) => value.to_string(),
        None => keyspec
            .split_whitespace()
            .find_map(|word| word.strip_prefix("node="))
            .map(str::to_string)
            .unwrap_or_default(),
    };
    let expected = match parse_node_id_hex(&expected_text) {
        Ok(node) => node,
        Err(error) => {
            eprintln!("9pcon: -N expected peer node id required ({error})");
            return 2;
        }
    };
    let ctl = meshsession::FACTOTUM_RPC.replace("/rpc", "/ctl");
    let crl = match meshsession::LiveCrl::for_domain(domain, &ctl) {
        Ok(crl) => std::sync::Arc::new(crl),
        Err(error) => {
            eprintln!("9pcon: current CRL unavailable: {error}");
            return 1;
        }
    };
    if let Err(error) = crl.admit_new() {
        eprintln!("9pcon: current CRL refused: {error}");
        return 1;
    }
    let mut stream = match TcpStream::connect(address) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("9pcon: {address}: {error}");
            return 1;
        }
    };
    let rpc = match meshsession::FileRpc::open(meshsession::FACTOTUM_RPC) {
        Ok(rpc) => rpc,
        Err(error) => {
            eprintln!("9pcon: factotum: {error}");
            return 1;
        }
    };
    let rpc = match meshsession::line_rpc(rpc, 4096) {
        Ok(rpc) => rpc,
        Err(error) => {
            eprintln!("9pcon: factotum rpc: {error}");
            return 1;
        }
    };
    let profile_name = keyspec
        .split_whitespace()
        .find_map(|word| word.strip_prefix("profile="))
        .unwrap_or("mesh");
    let options = meshsession::segmented::stream::Options::timeout(
        std::time::Duration::from_secs(60),
    )
    .expect_peer(expected);
    let session = match meshsession::segmented::stream::dial_with(
        &mut stream,
        rpc,
        profile_name,
        aname,
        &uname,
        &options,
    ) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("9pcon: authenticated 9P2000.aead handshake failed: {error}");
            return 1;
        }
    };
    let reader = match stream.try_clone() {
        Ok(reader) => reader,
        Err(error) => {
            eprintln!("9pcon: stream clone: {error}");
            return 1;
        }
    };
    let msize = session.msize;
    let duplex = session.sealed(reader, stream).into_duplex();
    let mut console = NinepCon::new_authenticated(duplex, msize);
    let run_lines = run_ninep_lines::<meshsession::sealed::SealedDuplex<std::net::TcpStream, std::net::TcpStream>>;
    if let Some(path) = flags.value('c') {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("9pcon: {error}");
                return 1;
            }
        };
        let mut lines = text.lines().map(str::to_string);
        run_lines(&mut console, &mut lines);
    } else {
        let mut lines = io::stdin().lock().lines().map_while(Result::ok);
        run_lines(&mut console, &mut lines);
    }
    if console.had_error() { 1 } else { 0 }
}

fn run_ninep_lines<S: Read + Write>(
    console: &mut NinepCon<S>,
    lines: &mut dyn Iterator<Item = String>,
) {
    for line in lines {
        for reply in console.execute(&line) {
            println!("{reply}");
        }
        if line.trim() == "quit" || line.trim() == "q" {
            break;
        }
    }
}

fn parse_node_id_hex(text: &str) -> Result<[u8; 16], &'static str> {
    let text = text.trim();
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("mesh node id must be 32 hex digits");
    }
    let mut out = [0u8; 16];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "mesh node id is not hex")?;
    }
    Ok(out)
}

fn clog_cli(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("clog", args, "", "h") else { return 2 };
    if flags.rest.len() < 2 {
        eprintln!("clog: console logfile");
        return 2;
    }
    let console = if flags.rest[0] == "-" {
        Box::new(io::stdin()) as Box<dyn Read>
    } else {
        match fs::File::open(&flags.rest[0]) {
            Ok(file) => Box::new(file) as Box<dyn Read>,
            Err(error) => {
                eprintln!("clog: {error}");
                return 1;
            }
        }
    };
    let mut log = match fs::OpenOptions::new().create(true).append(true).open(&flags.rest[1]) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("clog: {error}");
            return 1;
        }
    };
    match clog::collect(BufReader::new(console), &mut log, now_unix) {
        Ok(_) => 0,
        Err(error) => {
            eprintln!("clog: {error}");
            1
        }
    }
}

fn consolefs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("consolefs", args, "", "h") else { return 2 };
    let mut fs = ConsoleFs::new();
    for name in &flags.rest {
        fs.add(name.clone());
    }
    serve(&mut fs)
}

fn data2s_cli(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("data2s", args, "", "h") else { return 2 };
    let Some(name) = flags.rest.first() else {
        eprintln!("data2s: name required");
        return 2;
    };
    let data = match read_stdin() {
        Ok(data) => data,
        Err(code) => return code,
    };
    print!("{}", data2s(name, &data));
    0
}

fn depend(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("depend", args, "t", "h") else { return 2 };
    let target = flags.value('t').map(PathBuf::from);
    for file in &flags.rest {
        let path = PathBuf::from(file);
        match dependencies(&path, &[]) {
            Ok(deps) => {
                let target = target.clone().unwrap_or_else(|| path.with_extension("o"));
                print!("{}", depend_rule(&target, &deps));
            }
            Err(error) => {
                eprintln!("depend: {error}");
                return 1;
            }
        }
    }
    0
}

fn disksim(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("disksim", args, "c", "h") else { return 2 };
    let capacity = flags.value('c').and_then(|value| value.parse().ok()).unwrap_or(1 << 20);
    let mut fs = DiskSim::new(capacity);
    serve(&mut fs)
}

fn flashfs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("flashfs", args, "i", "h") else { return 2 };
    let Some(path) = flags.value('i') else {
        eprintln!("flashfs: -i image required");
        return 2;
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("flashfs: {error}");
            return 1;
        }
    };
    match FlashImage::parse(&bytes) {
        Ok(image) => {
            let mut fs = FlashFs::new(image);
            serve(&mut fs)
        }
        Err(error) => {
            eprintln!("flashfs: {error}");
            1
        }
    }
}

fn mkflashfs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mkflashfs", args, "o", "h") else { return 2 };
    let Some(output) = flags.value('o') else {
        eprintln!("mkflashfs: -o image required");
        return 2;
    };
    let Some(directory) = flags.rest.first() else {
        eprintln!("mkflashfs: directory required");
        return 2;
    };
    match FlashImage::from_dir(Path::new(directory)) {
        Ok(image) => match fs::write(output, image.build()) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("mkflashfs: {error}");
                1
            }
        },
        Err(error) => {
            eprintln!("mkflashfs: {error}");
            1
        }
    }
}

fn getflags(args: &[String]) -> i32 {
    let flagfmt = std::env::var("flagfmt").unwrap_or_default();
    if flagfmt.is_empty() {
        eprintln!("$flagfmt not set");
        println!("exit 'missing flagfmt'");
        return 0;
    }
    match crate::getflags::parse(&flagfmt, args) {
        Ok(parsed) => {
            print!("{}", crate::getflags::render(&flagfmt, &parsed));
            0
        }
        Err(_) => {
            println!("status=usage");
            0
        }
    }
}

fn gpsfs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("gpsfs", args, "f", "th") else { return 2 };
    let mut fs = GpsFs::new();
    if let Some(path) = flags.value('f')
        && let Ok(text) = fs::read_to_string(path)
    {
        fs.feed(&text);
    }
    if flags.toggle('t') {
        println!("{:?}", fs.fix);
        return 0;
    }
    serve(&mut fs)
}

fn htmlsanitize(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("htmlsanitize", args, "", "h") else { return 2 };
    let text = match read_text(flags.rest.first().map(String::as_str)) {
        Ok(text) => text,
        Err(code) => return code,
    };
    print!("{}", html_sanitize(&text));
    0
}

fn lines(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("lines", args, "", "h") else { return 2 };
    let mut out = io::stdout().lock();
    if flags.rest.is_empty() {
        return match copy_lines(io::stdin().lock(), &mut out) {
            Ok(_) => 0,
            Err(error) => {
                eprintln!("lines: {error}");
                1
            }
        };
    }
    for path in &flags.rest {
        match fs::File::open(path) {
            Ok(file) => {
                if let Err(error) = copy_lines(BufReader::new(file), &mut out) {
                    eprintln!("lines: {error}");
                    return 1;
                }
            }
            Err(error) => {
                eprintln!("lines: {path}: {error}");
                return 1;
            }
        }
    }
    0
}

fn mklatinkbd(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mklatinkbd", args, "", "rh") else { return 2 };
    let text = match read_text(flags.rest.first().map(String::as_str)) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let table = ComposeTable::parse(&text);
    if flags.toggle('r') {
        print!("{}", table.to_numbers());
    } else {
        print!("{}", table.to_c());
    }
    0
}

fn mouse(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mouse", args, "f", "h") else { return 2 };
    let data = match read_input(flags.value('f')) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let mut decoder = MouseDecoder::new();
    let mut out = io::stdout().lock();
    for byte in data {
        if let Some(event) = decoder.feed(byte) {
            let _ = out.write_all(event.to_line().as_bytes());
        }
    }
    0
}

fn msexceltables(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("msexceltables", args, "", "h") else { return 2 };
    let data = match read_input(flags.rest.first().map(String::as_str)) {
        Ok(data) => data,
        Err(code) => return code,
    };
    match parse_biff(&data) {
        Ok(sheet) => {
            print!("{}", sheet.to_tsv());
            0
        }
        Err(error) => {
            eprintln!("msexceltables: {error}");
            1
        }
    }
}

fn mswordstrings_cli(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mswordstrings", args, "n", "h") else { return 2 };
    let minimum: usize = flags.value('n').and_then(|value| value.parse().ok()).unwrap_or(4);
    let data = match read_input(flags.rest.first().map(String::as_str)) {
        Ok(data) => data,
        Err(code) => return code,
    };
    for string in mswordstrings::extract(&data, minimum) {
        println!("{string}");
    }
    0
}

fn olefs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("olefs", args, "f", "h") else { return 2 };
    let Some(path) = flags.value('f') else {
        eprintln!("olefs: -f file required");
        return 2;
    };
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) => {
            eprintln!("olefs: {error}");
            return 1;
        }
    };
    match OleFs::parse(&data) {
        Ok(mut fs) => serve(&mut fs),
        Err(error) => {
            eprintln!("olefs: {error}");
            1
        }
    }
}

struct RpcTcp {
    stream: TcpStream,
}

impl Transport for RpcTcp {
    fn call(&mut self, message: &[u8]) -> Result<Vec<u8>, String> {
        let mark = 0x8000_0000u32 | message.len() as u32;
        self.stream.write_all(&mark.to_be_bytes()).map_err(|error| error.to_string())?;
        self.stream.write_all(message).map_err(|error| error.to_string())?;
        self.stream.flush().map_err(|error| error.to_string())?;
        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header).map_err(|error| error.to_string())?;
        let length = u32::from_be_bytes(header) & 0x7fff_ffff;
        let mut reply = vec![0u8; length as usize];
        self.stream.read_exact(&mut reply).map_err(|error| error.to_string())?;
        Ok(reply)
    }
}

fn portmap(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("portmap", args, "s", "h") else { return 2 };
    let Some(server) = flags.value('s') else {
        eprintln!("portmap: -s host required");
        return 2;
    };
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:111") };
    let stream = match TcpStream::connect(&address) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("portmap: {error}");
            return 1;
        }
    };
    let mut client = PortmapClient::new(RpcTcp { stream });
    let command = flags.rest.first().map(String::as_str).unwrap_or("dump");
    match command {
        "null" => match client.null() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("portmap: {error}");
                1
            }
        },
        "dump" => match client.dump() {
            Ok(mappings) => {
                for Mapping { program, version, protocol, port } in mappings {
                    println!("{program} {version} {protocol} {port}");
                }
                0
            }
            Err(error) => {
                eprintln!("portmap: {error}");
                1
            }
        },
        "getport" => {
            let program = flags.rest.get(1).and_then(|value| value.parse().ok()).unwrap_or(0);
            let version = flags.rest.get(2).and_then(|value| value.parse().ok()).unwrap_or(0);
            let protocol =
                flags.rest.get(3).and_then(|value| value.parse().ok()).unwrap_or(IPPROTO_TCP);
            let _ = IPPROTO_UDP;
            match client.getport(program, version, protocol) {
                Ok(port) => {
                    println!("{port}");
                    0
                }
                Err(error) => {
                    eprintln!("portmap: {error}");
                    1
                }
            }
        }
        _ => {
            eprintln!("portmap: unknown command {command}");
            2
        }
    }
}

fn rdwr(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("rdwr", args, "w", "h") else { return 2 };
    let Some(path) = flags.rest.first() else {
        eprintln!("rdwr: file required");
        return 2;
    };
    let mut file =
        match fs::OpenOptions::new().read(true).write(flags.value('w').is_some()).open(path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("rdwr: {error}");
                return 1;
            }
        };
    match flags.value('w') {
        Some(text) => match rdwr_once(&mut file, text.as_bytes()) {
            Ok(data) => {
                println!("{}", String::from_utf8_lossy(&data));
                0
            }
            Err(error) => {
                eprintln!("rdwr: {error}");
                1
            }
        },
        None => {
            let mut data = Vec::new();
            match file.read_to_end(&mut data) {
                Ok(_) => {
                    print!("{}", String::from_utf8_lossy(&data));
                    0
                }
                Err(error) => {
                    eprintln!("rdwr: {error}");
                    1
                }
            }
        }
    }
}

fn reboot_cli(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("reboot", args, "f", "h") else { return 2 };
    let path = PathBuf::from(flags.value('f').unwrap_or("#c/reboot"));
    match crate::misc::reboot_file(&path) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("reboot: {error}");
            1
        }
    }
}

fn searchfs(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("searchfs", args, "d", "h") else { return 2 };
    let mut fs = SearchFs::new();
    let mut files = flags.rest.clone();
    if let Some(directory) = flags.value('d') {
        files.extend(collect_files(Path::new(directory)));
    }
    for path in files {
        if let Ok(text) = fs::read_to_string(&path) {
            let name = Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            fs.add(name, text);
        }
    }
    serve(&mut fs)
}

fn collect_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(root) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_files(&path));
        } else if path.is_file() {
            out.push(path.display().to_string());
        }
    }
    out
}

fn statusbar(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("statusbar", args, "tdsnw", "h") else { return 2 };
    let bar = StatusBar {
        total: flags.value('t').and_then(|value| value.parse().ok()).unwrap_or(0),
        done: flags.value('d').and_then(|value| value.parse().ok()).unwrap_or(0),
        started: flags.value('s').and_then(|value| value.parse().ok()).unwrap_or(0),
        now: flags.value('n').and_then(|value| value.parse().ok()).unwrap_or_else(now_unix),
    };
    let width = flags.value('w').and_then(|value| value.parse().ok()).unwrap_or(40);
    println!("{}", bar.render(width));
    0
}

fn stub(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("stub", args, "", "Dh") else { return 2 };
    let Some(path) = flags.rest.first() else {
        eprintln!("stub: name required");
        return 2;
    };
    let name = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    let mut fs = if flags.toggle('D') { StubFs::dir(name) } else { StubFs::file(name) };
    serve(&mut fs)
}

struct Udp {
    socket: UdpSocket,
}

impl UdpTransport for Udp {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>, String> {
        self.socket.send(request).map_err(|error| error.to_string())?;
        let mut buffer = [0u8; 512];
        let read = self.socket.recv(&mut buffer).map_err(|error| error.to_string())?;
        Ok(buffer[..read].to_vec())
    }
}

fn timesync(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("timesync", args, "sf", "nh") else { return 2 };
    let Some(server) = flags.value('s') else {
        eprintln!("timesync: -s server required");
        return 2;
    };
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:123") };
    let socket = match UdpSocket::bind("0.0.0.0:0") {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("timesync: {error}");
            return 1;
        }
    };
    if let Err(error) = socket.connect(&address) {
        eprintln!("timesync: {address}: {error}");
        return 1;
    }
    let mut client = TimeClient::new(Udp { socket }, TimeClock);
    let sync: Sync = match client.query() {
        Ok(sync) => sync,
        Err(error) => {
            eprintln!("timesync: {error}");
            return 1;
        }
    };
    println!("offset {:.6} delay {:.6} stratum {}", sync.offset, sync.delay, sync.stratum);
    if !flags.toggle('n') {
        let path = PathBuf::from(flags.value('f').unwrap_or("#c/bintime"));
        let mut sink = FileSink::new(path);
        if let Err(error) = sink.write_epoch(sync.server_time + sync.offset) {
            eprintln!("timesync: {error}");
            return 1;
        }
    }
    0
}

fn zero(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("zero", args, "", "h") else { return 2 };
    let mut input: Box<dyn Read> = match flags.rest.first() {
        Some(path) => match fs::File::open(path) {
            Ok(file) => Box::new(file),
            Err(error) => {
                eprintln!("zero: {error}");
                return 1;
            }
        },
        None => Box::new(io::stdin()),
    };
    let mut out = io::stdout().lock();
    match crate::misc::zero_prefix(&mut input, &mut out) {
        Ok(_) => 0,
        Err(error) => {
            eprintln!("zero: {error}");
            1
        }
    }
}

fn usbd(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("usbd", args, "d", "Hh") else { return 2 };
    if let Some(path) = flags.value('d') {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("usbd: {error}");
                return 1;
            }
        };
        return match DeviceDescriptor::parse(&data) {
            Ok(descriptor) => {
                println!(
                    "vendor {:04x} product {:04x} usb {:04x} class {:02x} configurations {}",
                    descriptor.vendor,
                    descriptor.product,
                    descriptor.usb_version,
                    descriptor.class,
                    descriptor.configurations
                );
                0
            }
            Err(error) => {
                eprintln!("usbd: {error}");
                1
            }
        };
    }
    let hub = {
        let mut bytes = vec![0u8; 9];
        bytes[0] = 9;
        bytes[1] = 0x29;
        bytes[2] = 4;
        match HubDescriptor::parse(&bytes) {
            Ok(hub) => hub,
            Err(error) => {
                eprintln!("usbd: {error}");
                return 1;
            }
        }
    };
    println!("hub ports {} compound {}", hub.ports, hub.compound());
    0
}

fn disk(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("disk", args, "", "th") else { return 2 };
    if flags.toggle('t') {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x28;
        let cbw = Cbw { tag: 1, data_length: 512, direction_in: true, lun: 0, cdb };
        println!("CBW {} {:08x}", String::from_utf8_lossy(&cbw.encode()[..4]), CBW_SIGNATURE);
        let csw = Csw { tag: 1, residue: 0, status: 0 };
        println!("CSW USBS {:08x} status {}", CSW_SIGNATURE, csw.status);
        return 0;
    }
    eprintln!("disk: a USB controller endpoint is required (use -t for the protocol core)");
    1
}

fn kb(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("kb", args, "f", "h") else { return 2 };
    let data = match read_input(flags.value('f')) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let mut keyboard = Keyboard::new();
    let mut out = io::stdout().lock();
    for report in data.chunks(8) {
        if let Some(report) = KeyboardReport::parse(report) {
            let event = keyboard.feed(&report);
            let _ = out.write_all(event.text.as_bytes());
        }
        if (3..=4).contains(&report.len())
            && let Some(mouse) = MouseReport::parse(report)
        {
            let _ = out.write_all(mouse.to_line().as_bytes());
        }
    }
    0
}

fn serial(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("serial", args, "c", "h") else { return 2 };
    let baud: u32 = flags.value('c').and_then(|value| value.parse().ok()).unwrap_or(9600);
    let coding = LineCoding { baud, ..LineCoding::default_9600() };
    println!("line coding {:02x?}", coding.encode());
    let divisor = ftdi_divisor(baud);
    println!("ftdi divisor value {:#06x} index {:#06x}", divisor.value, divisor.index);
    0
}

fn ether(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("ether", args, "f", "h") else { return 2 };
    let data = match read_input(flags.value('f')) {
        Ok(data) => data,
        Err(code) => return code,
    };
    match Frame::parse(&data) {
        Ok(frame) => {
            println!("ethertype {:04x} {} bytes", frame.ethertype, frame.payload.len());
            0
        }
        Err(error) => {
            eprintln!("ether: {error}");
            1
        }
    }
}

fn audio(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("audio", args, "f", "h") else { return 2 };
    let data = match read_input(flags.value('f')) {
        Ok(data) => data,
        Err(code) => return code,
    };
    let format = parse_uac1(&data).or_else(|_| parse_uac2(&data));
    match format {
        Ok(format) => {
            println!(
                "channels {} subframe {} bits {} rates {:?}",
                format.channels, format.subframe_size, format.bit_resolution, format.sample_rates
            );
            0
        }
        Err(error) => {
            eprintln!("audio: {error}");
            1
        }
    }
}

fn print(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("print", args, "s", "h") else { return 2 };
    let status = flags
        .value('s')
        .and_then(|value| u8::from_str_radix(value.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    let status = PortStatus::parse(status);
    println!(
        "paper_empty {} not_selected {} paper_feed {}",
        status.paper_empty, status.not_selected, status.paper_feed
    );
    0
}

/// The current time.
pub fn clock() -> i64 {
    now_unix()
}

/// Read a namespace file, for tests.
pub fn namespace(path: &Path) -> io::Result<Namespace> {
    Namespace::load(path)
}

#[cfg(test)]
mod serve_tests {
    use super::*;
    use r9_9p::{
        Exts, Msg, NOFID, NOTAG, VERSION, VERSION_EXTENDED, VolatilityClass, decode_ext_msg,
        encode_ext_msg, read_message, write_message,
    };

    struct Duplex {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.at >= self.inbox.len() {
                return Ok(0);
            }
            let count = (self.inbox.len() - self.at).min(buf.len());
            buf[..count].copy_from_slice(&self.inbox[self.at..self.at + count]);
            self.at += count;
            Ok(count)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn push_classic(input: &mut Vec<u8>, msg: Msg) {
        write_message(input, &msg.to_vec().unwrap()).unwrap();
    }

    fn push_extended(input: &mut Vec<u8>, msg: Msg) {
        let frame = encode_ext_msg(&msg, &Exts::default()).unwrap();
        write_message(input, &frame).unwrap();
    }

    #[test]
    fn serve_stream_falls_back_to_classic_and_negotiates_extended() {
        let mut classic_input = Vec::new();
        push_classic(
            &mut classic_input,
            Msg::Tversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() },
        );
        push_classic(
            &mut classic_input,
            Msg::Tattach {
                tag: 1,
                fid: 0,
                afid: NOFID,
                uname: b"u".to_vec(),
                aname: Vec::new(),
            },
        );
        push_classic(&mut classic_input, Msg::Tcompound { tag: 2, num_ops: 0, op_stream: Vec::new() });
        let mut console = ConsoleFs::new();
        console.add("c");
        let mut conn = Duplex { inbox: classic_input, at: 0, outbox: Vec::new() };
        assert_eq!(serve_stream(&mut conn, &mut console), 0);
        let mut rest = conn.outbox.as_slice();
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        let (rv, _) = Msg::decode(&bytes).unwrap();
        assert_eq!(rv, Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION.to_vec() });
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        assert!(matches!(Msg::decode(&bytes).unwrap().0, Msg::Rattach { .. }));
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        assert!(matches!(Msg::decode(&bytes).unwrap().0, Msg::Rerror { tag: 2, .. }));
        assert!(rest.is_empty());

        let mut extended_input = Vec::new();
        push_classic(
            &mut extended_input,
            Msg::Tversion {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
            },
        );
        push_extended(
            &mut extended_input,
            Msg::Tattach {
                tag: 1,
                fid: 0,
                afid: NOFID,
                uname: b"u".to_vec(),
                aname: Vec::new(),
            },
        );
        push_extended(
            &mut extended_input,
            Msg::Twalk {
                tag: 2,
                fid: 0,
                newfid: 1,
                wname: vec![b"c".to_vec(), b"out".to_vec()],
            },
        );
        let mut console = ConsoleFs::new();
        console.add("c");
        let mut conn = Duplex { inbox: extended_input, at: 0, outbox: Vec::new() };
        assert_eq!(serve_stream(&mut conn, &mut console), 0);
        let mut rest = conn.outbox.as_slice();
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        let (rv, _) = Msg::decode(&bytes).unwrap();
        assert_eq!(
            rv,
            Msg::Rversion { tag: NOTAG, msize: 8192, version: VERSION_EXTENDED.to_vec() }
        );
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        let (attach, frame) = decode_ext_msg(&bytes).unwrap();
        assert!(matches!(attach, Msg::Rattach { .. }));
        assert_eq!(frame.exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));
        let bytes = read_message(&mut rest, 8192).unwrap().unwrap();
        let (walk, frame) = decode_ext_msg(&bytes).unwrap();
        assert!(matches!(walk, Msg::Rwalk { .. }));
        assert_eq!(frame.exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));
        assert!(frame.exts.stream_prio.is_some());
        assert!(rest.is_empty());
    }
}

#[cfg(test)]
mod secstored_tests {
    use super::*;

    #[test]
    fn secstored_refuses_to_serve_without_pak() {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port().to_string();
        drop(probe);
        let server_args = vec!["-b".to_string(), port.clone()];
        let flag_args = vec!["-S".to_string(), "-b".to_string(), port.clone()];
        assert_eq!(dispatch("secstored", &server_args), 1);
        assert_eq!(dispatch("secstore", &flag_args), 1);
        let port: u16 = port.parse().unwrap();
        assert!(std::net::TcpListener::bind(("0.0.0.0", port)).is_ok(), "nothing may be listening");
    }
}

#[cfg(test)]
mod ninep_cli_tests {
    use super::dispatch;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn ninep_con_requires_the_authenticated_aead_contract() {
        assert_eq!(dispatch("9pcon", &args(&["-a", "127.0.0.1:5640"])), 2);
        assert_eq!(dispatch("9pcon", &args(&["-a", "127.0.0.1:5640", "-d", "lab.r9"])), 2);
        assert_eq!(
            dispatch("9pcon", &args(&["-a", "127.0.0.1:5640", "-d", "lab.r9", "-n", "fossil"])),
            2
        );
        assert_eq!(
            dispatch(
                "9pcon",
                &args(&[
                    "-a", "127.0.0.1:5640", "-d", "lab.r9", "-n", "fossil", "-N", "nothex",
                ]),
            ),
            2
        );
        assert_eq!(
            dispatch(
                "9pcon",
                &args(&[
                    "-a", "127.0.0.1:5640", "-d", "lab.r9", "-n", "fossil", "-N",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                ]),
            ),
            1,
            "no current CRL/factotum refuses before dialing"
        );
    }
}
