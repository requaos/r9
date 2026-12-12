//! `listen` and `listen1` — announce a service and run a handler for each
//! accepted conversation.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use crate::cli::Args;
use crate::netio::NetFs;

/// What an accepted connection does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service {
    Echo,
    Discard,
    Daytime,
    Exec(String),
}

impl Service {
    pub fn parse(name: &str) -> Service {
        match name {
            "echo" => Service::Echo,
            "discard" => Service::Discard,
            "daytime" => Service::Daytime,
            _ => Service::Exec(name.to_string()),
        }
    }

    pub fn handle(&self, mut stream: TcpStream) -> std::io::Result<()> {
        match self {
            Service::Echo => {
                let mut buf = [0u8; 8192];
                loop {
                    let n = stream.read(&mut buf)?;
                    if n == 0 {
                        return Ok(());
                    }
                    stream.write_all(&buf[..n])?;
                }
            }
            Service::Discard => {
                let mut buf = [0u8; 8192];
                while stream.read(&mut buf)? > 0 {}
                Ok(())
            }
            Service::Daytime => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                stream.write_all(format!("{}\r\n", rfc1123(now)).as_bytes())
            }
            Service::Exec(command) => {
                use std::process::{Command, Stdio};
                let mut child = Command::new("sh")
                    .arg("-c")
                    .arg(command)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                if let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) {
                    let mut writer = stream.try_clone()?;
                    let pump_in = std::thread::spawn(move || {
                        let _ = std::io::copy(&mut writer, &mut input);
                    });
                    let _ = std::io::copy(&mut output, &mut stream);
                    let _ = pump_in.join();
                }
                let _ = child.wait();
                Ok(())
            }
        }
    }
}

fn rfc1123(secs: u64) -> String {
    // The epoch is a Thursday; rotate the weekday and the month table.
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let weekdays = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (year, day_of_year) = civil_from_days(days as i64);
    let month = month_of(day_of_year, year);
    let day = day_of_year - day_before(year, month) + 1;
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        weekdays[(days % 7) as usize],
        day,
        months[(month - 1) as usize],
        year,
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let d = doy - (153 * mp + 2) / 5 + 1;
    let _ = d;
    (y, doy)
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn month_of(doy: i64, year: i64) -> i64 {
    let mut d = doy;
    for m in 1..=12 {
        let days = day_before(year, m + 1) - day_before(year, m);
        if d < days {
            return m;
        }
        d -= days;
    }
    12
}

fn day_before(year: i64, month: i64) -> i64 {
    let mut_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut n = 0;
    for (i, d) in mut_days.iter().enumerate() {
        if i as i64 + 1 < month {
            n += d;
        }
    }
    if month > 2 && is_leap(year) {
        n += 1;
    }
    n
}

/// Bind, accept up to `max` connections (none for infinite), and handle
/// each in turn.  The answer is the bound address, useful on port 0.
pub fn serve(listener: TcpListener, service: Service, max: Option<usize>) -> std::io::Result<()> {
    for (accepted, conn) in listener.incoming().enumerate() {
        let stream = conn?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        service.handle(stream)?;
        if max.is_some_and(|m| accepted + 1 >= m) {
            return Ok(());
        }
    }
    Ok(())
}

/// Bind on `addr` and return the listener (port 0 is resolved).
pub fn bind(addr: &str) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr)
}

pub fn serve_one(addr: &str, service: Service) -> std::io::Result<SocketAddr> {
    let listener = bind(addr)?;
    let local = listener.local_addr()?;
    serve(listener, service, Some(1))?;
    Ok(local)
}

/// The `/net` verbs a listener writes: the clone, then announce.
pub fn announce_verbs(proto: &str, port: u16, wildcard: bool) -> (String, String) {
    let service = if wildcard { "*".to_string() } else { port.to_string() };
    (format!("{proto}/clone"), format!("announce *!{service}"))
}

/// Announce through a mounted `/net`, returning the conversation path.
pub fn announce_net(net: &mut dyn NetFs, proto: &str, port: u16) -> Result<String, String> {
    let conv = crate::netio::clone_conv(net, proto).map_err(|e| e.to_string())?;
    let (_, verb) = announce_verbs(proto, port, true);
    net.write_str(&format!("{conv}/ctl"), &verb).map_err(|e| e.to_string())?;
    Ok(conv)
}

const _USAGE: &str = "listen [-a addr] [-n count] [-s service] [command]";

fn listen_common(args: &[String], once: bool, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "ansp") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "listen: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:7");
    let service = if let Some(cmd) = a.value('s') {
        Service::parse(cmd)
    } else if let Some(cmd) = a.operand(0) {
        Service::parse(cmd)
    } else {
        Service::Echo
    };
    let max = if once { Some(1) } else { a.value('n').and_then(|n| n.parse().ok()) };
    let listener = match bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "listen: bind {addr}: {e}");
            return 1;
        }
    };
    if let Ok(local) = listener.local_addr() {
        let _ = writeln!(stderr, "listen: {local} {service:?}");
    }
    match serve(listener, service, max) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "listen: {e}");
            1
        }
    }
}

/// `listen`: announce and dispatch until stopped.
pub fn cmd_listen(args: &[String], stderr: &mut dyn Write) -> i32 {
    listen_common(args, false, stderr)
}

/// `listen1`: one connection, then exit.
pub fn cmd_listen1(args: &[String], stderr: &mut dyn Write) -> i32 {
    listen_common(args, true, stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announce_verbs_name_the_port() {
        assert_eq!(announce_verbs("tcp", 80, true), ("tcp/clone".into(), "announce *!*".into()));
        assert_eq!(announce_verbs("tcp", 80, false), ("tcp/clone".into(), "announce *!80".into()));
    }

    #[test]
    fn listen1_echoes_one_connection() {
        let listener = bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || serve(listener, Service::Echo, Some(1)).unwrap());
        let mut client = TcpStream::connect(addr).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        client.write_all(b"hello").unwrap();
        let mut buf = [0u8; 5];
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello");
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn daytime_answers_a_date() {
        let listener = bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || serve(listener, Service::Daytime, Some(1)).unwrap());
        let mut client = TcpStream::connect(addr).unwrap();
        let mut text = String::new();
        client.read_to_string(&mut text).unwrap();
        assert!(text.contains("GMT"), "{text}");
        server.join().unwrap();
    }
}
