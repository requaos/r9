use super::*;
use std::process::Child;
use std::time::{Duration, Instant};

fn start(role: &str) -> Child {
    let mut child = Command::new("/bin/factotum")
        .args(["login-v3", "/is4/cpu-client.conf", "/bin/is4live", "deploy", "member", role])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stdin.take().unwrap();
    pipe.write_all(&CLIENT).unwrap();
    pipe.write_all(&PSK).unwrap();
    child
}

fn wait_for(path: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !Path::new(path).exists() {
        assert!(Instant::now() < deadline, "missing {path}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn session(args: &[&str]) -> bool {
    Command::new("/bin/session").args(args).status().unwrap().success()
}

fn listing() -> String {
    fs::read_to_string("#¤/sessions").unwrap()
}

pub fn member(role: &str) {
    assert_eq!(fs::read_to_string("#c/user").unwrap().trim(), "ada");
    let text = fs::read_to_string("#c/principal").unwrap();
    assert!(text.contains(&format!("uid={WIDE} ")) && text.contains(&format!("serial={WIDE} ")));
    let sid = text.split_whitespace().find_map(|w| w.strip_prefix("sid=")).unwrap();
    assert_eq!(sid.len(), 32);
    match role {
        "screen" => {
            fs::write("/tmp/screen-sid", sid).unwrap();
            use std::os::r9::process::CommandExt;
            panic!("rio: {}", Command::new("/bin/rio").arg("--persistent").exec());
        }
        "seat" => {
            let target = fs::read_to_string("/tmp/screen-sid").unwrap();
            let mut rio = Command::new("/bin/rio").arg("--seat").spawn().unwrap();
            for (generation, mode) in [(2, "-w"), (4, "-f")] {
                let deadline = Instant::now() + Duration::from_secs(45);
                while !listing().contains(&format!("{target} {generation} detached")) {
                    assert!(
                        rio.try_wait().unwrap().is_none() && Instant::now() < deadline,
                        "seat unavailable"
                    );
                    std::thread::sleep(Duration::from_millis(100));
                }
                assert!(session(&["attach", mode, &target]));
            }
            while !listing().contains(&format!("{target} 6 detached")) {
                assert!(rio.try_wait().unwrap().is_none());
                std::thread::sleep(Duration::from_millis(100));
            }
            wait_for("/tmp/view-back");
            assert_eq!(fs::read_to_string("/tmp/view-state").unwrap().trim(), "window");
            println!("is5: physical seat regained its shell");
            fs::write("/tmp/view-ok", b"ok").unwrap();
        }
        "first" => {
            assert!(session(&["detach"]));
            assert_eq!(listing(), format!("{sid} 2 detached\n"));
            fs::write("/tmp/sid", sid).unwrap();
            println!("is5: first login detached");
            fs::write("/tmp/detached", b"ok").unwrap();
            wait_for("/tmp/logout");
            assert_eq!(listing(), format!("{sid} 6 detached\n"));
            println!("is5: logout left detached sibling alive");
            fs::write("/tmp/survived", b"ok").unwrap();
        }
        "viewer" => {
            let other = fs::read_to_string("/tmp/sid").unwrap();
            assert_ne!(sid, other);
            assert_eq!(listing().lines().count(), 2);
            assert!(session(&["attach", "-w", &other]));
            assert!(listing().contains(&format!("{other} 3 window\n")));
            assert!(!session(&["detach", &other, "2"]));
            assert!(session(&["detach", &other, "3"]));
            assert!(session(&["attach", "-f", &other]));
            assert!(listing().contains(&format!("{other} 5 fullscreen\n")));
            println!("is5: window and fullscreen generations checked");
            use std::os::r9::process::CommandExt;
            panic!("logout exec failed: {}", Command::new("/bin/session").arg("logout").exec());
        }
        "other" => {
            assert_eq!(listing().lines().count(), 2);
            assert!(session(&["list"]));
            fs::write("/tmp/other", b"ok").unwrap();
        }
        "sibling" => {
            assert!(session(&["detach"]));
            fs::write("/tmp/other-ready", sid).unwrap();
            wait_for("/tmp/sibling-check");
            assert_eq!(listing(), format!("{sid} 2 detached\n"));
            println!("is5: independent sibling survived remote logout");
            fs::write("/tmp/other-alive", b"ok").unwrap();
        }
        _ => panic!("unknown role"),
    }
    std::thread::sleep(Duration::from_secs(60));
    panic!("login survived revoke");
}

pub fn sibling() {
    let mut other = start("sibling");
    wait_for("/tmp/other-ready");
    println!("is5: detached sibling ready");
    assert!(!other.wait().unwrap().success());
    println!("is5: sibling reaped");
}

pub fn graphics() {
    let mut screen = start("screen");
    wait_for("/tmp/screen-sid");
    let mut viewer = start("seat");
    wait_for("/tmp/view-ok");
    assert!(screen.try_wait().unwrap().is_none() && viewer.try_wait().unwrap().is_none());
    revoke();
    assert!(!screen.wait().unwrap().success());
    assert!(!viewer.wait().unwrap().success());
    println!("is5: compositors reaped");
}

pub fn revoke() {
    let mut ctl = fs::OpenOptions::new().write(true).open("#¤/revoke").unwrap();
    let domain = Domain::from_name(DOMAIN);
    ctl.write_all(format!("dom={domain} uid={WIDE}").as_bytes()).unwrap();
    println!("is5: domain revoke committed");
}

pub fn run() {
    let mut a = start("first");
    wait_for("/tmp/detached");
    let mut viewer = start("viewer");
    assert!(!viewer.wait().unwrap().success());
    assert!(a.try_wait().unwrap().is_none());
    fs::write("/tmp/logout", b"ok").unwrap();
    wait_for("/tmp/survived");
    let mut b = start("other");
    wait_for("/tmp/other");
    assert!(a.try_wait().unwrap().is_none() && b.try_wait().unwrap().is_none());
    let mut revoke = fs::OpenOptions::new().write(true).open("#¤/revoke").unwrap();
    let domain = Domain::from_name(DOMAIN);
    revoke.write_all(format!("dom={domain} uid={WIDE}").as_bytes()).unwrap();
    assert!(!a.wait().unwrap().success());
    assert!(!b.wait().unwrap().success());
    println!("is5: administrative revocation reaped both logins");
}
