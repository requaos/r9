//! Telnet's option negotiation and data escaping, and the `telnet` and
//! `telnetd` stream pumps.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::cli::Args;

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;

pub const OPT_ECHO: u8 = 1;
pub const OPT_SUPPRESS_GO_AHEAD: u8 = 3;
pub const OPT_NAWS: u8 = 31;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Data(Vec<u8>),
    Command { verb: u8, option: u8 },
    Sub { option: u8, data: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    Iac,
    Verb(u8),
    Sub(u8),
    SubIac(u8),
}

#[derive(Debug, Clone)]
pub struct Codec {
    state: State,
    data: Vec<u8>,
}

impl Default for Codec {
    fn default() -> Self {
        Codec { state: State::Data, data: Vec::new() }
    }
}

impl Codec {
    pub fn new() -> Codec {
        Codec::default()
    }

    /// Feed bytes and take the parsed events.  Incomplete sequences stay
    /// in the state machine for the next call.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        let mut data = std::mem::take(&mut self.data);
        for b in bytes {
            match self.state {
                State::Data => {
                    if *b == IAC {
                        if !data.is_empty() {
                            out.push(Event::Data(std::mem::take(&mut data)));
                        }
                        self.state = State::Iac;
                    } else {
                        data.push(*b);
                    }
                }
                State::Iac => match *b {
                    IAC => {
                        data.push(IAC);
                        self.state = State::Data;
                    }
                    WILL | WONT | DO | DONT => self.state = State::Verb(*b),
                    SB => self.state = State::Sub(0),
                    verb => {
                        out.push(Event::Command { verb, option: 0 });
                        self.state = State::Data;
                    }
                },
                State::Verb(verb) => {
                    out.push(Event::Command { verb, option: *b });
                    self.state = State::Data;
                }
                State::Sub(option) => {
                    if option == 0 {
                        self.state = State::Sub(*b);
                    } else if *b == IAC {
                        self.state = State::SubIac(option);
                    } else {
                        data.push(*b);
                    }
                }
                State::SubIac(option) => {
                    if *b == SE {
                        out.push(Event::Sub { option, data: std::mem::take(&mut data) });
                        self.state = State::Data;
                    } else {
                        data.push(IAC);
                        data.push(*b);
                        self.state = State::Sub(option);
                    }
                }
            }
        }
        if !data.is_empty() && self.state == State::Data {
            out.push(Event::Data(data));
        } else {
            self.data = data;
        }
        out
    }

    /// Double `IAC` in data so a peer does not read it as a command.
    pub fn encode(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for b in data {
            out.push(*b);
            if *b == IAC {
                out.push(IAC);
            }
        }
        out
    }
}

pub fn command(verb: u8, option: u8) -> [u8; 3] {
    [IAC, verb, option]
}

/// What a client offers a server at the start.
pub fn client_hello() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&command(WILL, OPT_NAWS));
    out.extend_from_slice(&command(DO, OPT_SUPPRESS_GO_AHEAD));
    out
}

/// What a server offers back.
pub fn server_hello() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&command(WILL, OPT_ECHO));
    out.extend_from_slice(&command(WILL, OPT_SUPPRESS_GO_AHEAD));
    out
}

/// `telnet [-8] [-l user] host [port]`: a raw terminal over telnet.
pub fn cmd_telnet(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "l") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "telnet: {e}");
            return 2;
        }
    };
    let Some(host) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: telnet [-8] [-l user] host [port]");
        return 2;
    };
    let port: u16 = a.operand(1).and_then(|p| p.parse().ok()).unwrap_or(23);
    let mut stream = match TcpStream::connect((host, port)) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "telnet: {host}:{port}: {e}");
            return 1;
        }
    };
    let _ = stream.write_all(&client_hello());
    let mut reader = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "telnet: {e}");
            return 1;
        }
    };
    let out = std::thread::spawn(move || {
        let mut codec = Codec::new();
        let mut buf = [0u8; 4096];
        let mut screen = std::io::stdout();
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            for event in codec.feed(&buf[..n]) {
                match event {
                    Event::Data(d) => {
                        let _ = screen.write_all(&d);
                    }
                    Event::Command { verb, option } if verb == DONT || verb == WONT => {
                        let reply = if verb == DONT { command(WONT, option) } else { command(DONT, option) };
                        let _ = reader.write_all(&reply);
                    }
                    _ => {}
                }
            }
            let _ = screen.flush();
        }
    });
    let mut buf = [0u8; 4096];
    while let Ok(n) = stdin.read(&mut buf) {
        if n == 0 {
            break;
        }
        if stream.write_all(&Codec::encode(&buf[..n])).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = out.join();
    let _ = stdout.flush();
    0
}

/// `telnetd [-a addr] [-1]`: negotiate and echo each connection.
pub fn cmd_telnetd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "a") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "telnetd: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:23");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "telnetd: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = stream.write_all(&server_hello());
        serve_telnet(&mut stream);
        if one {
            return 0;
        }
    }
    0
}

fn serve_telnet(stream: &mut TcpStream) {
    let mut codec = Codec::new();
    let mut buf = [0u8; 4096];
    loop {
        let Ok(n) = stream.read(&mut buf) else { return };
        if n == 0 {
            return;
        }
        for event in codec.feed(&buf[..n]) {
            match event {
                Event::Data(d) => {
                    if stream.write_all(&Codec::encode(&d)).is_err() {
                        return;
                    }
                }
                Event::Command { verb, option } => {
                    let reply = match verb {
                        WILL | DO => command(if verb == WILL { DO } else { WILL }, option),
                        WONT | DONT => command(if verb == WONT { DONT } else { WONT }, option),
                        _ => continue,
                    };
                    let _ = stream.write_all(&reply);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_and_commands_split() {
        let mut c = Codec::new();
        let mut input = b"hi".to_vec();
        input.extend_from_slice(&command(WILL, OPT_ECHO));
        input.extend_from_slice(b"there");
        let events = c.feed(&input);
        assert_eq!(events[0], Event::Data(b"hi".to_vec()));
        assert_eq!(events[1], Event::Command { verb: WILL, option: OPT_ECHO });
        assert_eq!(events[2], Event::Data(b"there".to_vec()));
    }

    #[test]
    fn escaped_iac_is_data() {
        let mut c = Codec::new();
        assert_eq!(c.feed(&[IAC, IAC]), vec![Event::Data(vec![IAC])]);
        assert_eq!(Codec::encode(&[b'a', IAC]), vec![b'a', IAC, IAC]);
    }

    #[test]
    fn subnegotiation_is_collected() {
        let mut c = Codec::new();
        let input = [IAC, SB, OPT_NAWS, 0, 80, 0, 24, IAC, SE];
        assert_eq!(
            c.feed(&input),
            vec![Event::Sub { option: OPT_NAWS, data: vec![0, 80, 0, 24] }]
        );
    }
}
