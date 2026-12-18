use factotum::migration::{IMAGE, Job, Link, image_digest, progress, snapshot_login};
use factotum::proto::noise_ik_v2::Resident;
use std::fs;
use std::net::TcpStream;
use std::os::r9::process::CommandExt;
use std::process::Command;
use std::time::Duration;

pub fn run(args: &[String]) -> Result<(), String> {
    let [action, endpoint, config] = args else {
        return Err("expected --send-v3|--receive-v3 IP:PORT /profile".into());
    };
    if action == "--receive-v3" {
        return Err(Command::new("/bin/factotum")
            .args(["receive-v3", endpoint, config])
            .exec()
            .to_string());
    }
    if !cfg!(target_arch = "aarch64") {
        return Err("register continuation requires ARM64".into());
    }
    let user = fs::read_to_string("#c/user").map_err(|e| e.to_string())?;
    let login = fs::read("#c/principal").map_err(|e| e.to_string())?;
    if user.trim() == "none" || login.is_empty() {
        return Err("named login required".into());
    }
    let proc = format!("#p/{}/ctl", std::process::id());
    for flag in [b"private".as_slice(), b"noswap"] {
        use std::io::Write;
        fs::OpenOptions::new()
            .write(true)
            .open(&proc)
            .and_then(|mut f| f.write_all(flag))
            .map_err(|e| e.to_string())?;
    }
    let agent = Resident::load(config.as_ref(), std::io::stdin().lock())?;
    let tcp = TcpStream::connect(endpoint).map_err(|e| e.to_string())?;
    let mut link = Link::open(tcp, &agent, meshsession::Role::Client)?;
    let job = Job(Command::new(IMAGE).spawn().map_err(|e| e.to_string())?);
    std::thread::sleep(Duration::from_millis(400));
    let snapshot = job.snapshot()?;
    let id = snapshot_login(&snapshot)?;
    if id.to_text() != login {
        return Err("job login changed".into());
    }
    if port::proc_mig::snapshot_principal(&snapshot)? != Some(id) {
        return Err("invalid snapshot envelope".into());
    }
    let count = progress(&snapshot, 0)?;
    println!("migd: frozen pid={} count={count}", job.0.id());
    link.send(&image_digest()?)?;
    link.send(&login)?;
    link.send(&snapshot)?;
    link.expect(b"prepared")?;
    job.stop()?;
    println!("migd: source reaped before commit");
    if !agent.current() || fs::read("#c/principal").map_err(|e| e.to_string())? != login {
        return Err("login expired".into());
    }
    link.send(b"commit")?;
    let ack = link.receive(24)?;
    if ack.len() != 24
        || ack[..16] != id.sid.0
        || u64::from_le_bytes(ack[16..].try_into().unwrap()) <= count
    {
        return Err("no remote progress".into());
    }
    println!("migd: remote progress and SID confirmed");
    while agent.current() && fs::read("#c/principal").is_ok_and(|p| p == login) {
        link.send(b"alive")?;
        link.expect(b"ok")?;
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("source login closed".into())
}
