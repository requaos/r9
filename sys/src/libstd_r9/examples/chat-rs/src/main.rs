#![forbid(unsafe_code)]

//! `chat-rs`: serve `/mnt/chat` over 9P or drive the `r9-gpui` client.

use std::io::{self, BufRead, Read, Write};

use chat_rs::{
    ChatServer, ChatWorkspace, Principal, USAGE, client::ChatClient, loopback, poll_theme,
};
use r9_gpui::theme::{DEFAULT_POLL_INTERVAL, ThemeWatcher};
use r9_gpui::{R9Platform, WindowOptions};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Options {
    serve: bool,
    client: bool,
    user: String,
    room: Option<String>,
    send: Option<String>,
    gui: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            serve: false,
            client: false,
            user: default_user(),
            room: None,
            send: None,
            gui: false,
        }
    }
}

fn default_user() -> String {
    std::fs::read_to_string("/dev/user")
        .or_else(|_| std::fs::read_to_string("/env/user"))
        .map(|text| text.trim().to_owned())
        .ok()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| String::from("larry"))
}

fn parse_args(raw: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < raw.len() {
        let flag = raw[index].clone();
        index += 1;
        let mut value = |name: &str| -> Result<String, String> {
            let value =
                raw.get(index).cloned().ok_or_else(|| format!("{name} requires a value"))?;
            index += 1;
            Ok(value)
        };
        match flag.as_str() {
            "--serve" => options.serve = true,
            "--client" => options.client = true,
            "--user" => options.user = value("--user")?,
            "--room" => options.room = Some(value("--room")?),
            "--send" => options.send = Some(value("--send")?),
            "--gui" => options.gui = true,
            "--headless" => options.gui = false,
            "--help" | "-h" => return Err(USAGE.to_owned()),
            "--version" => return Err(String::from("chat-rs phase-13")),
            other => return Err(format!("unrecognized argument '{other}'\n{USAGE}")),
        }
    }
    if options.serve && options.client {
        return Err(String::from("--serve and --client are mutually exclusive"));
    }
    Ok(options)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match parse_args(&args) {
        Ok(options) if options.serve => serve(),
        Ok(options) => client(options),
        Err(message) if message == "chat-rs phase-13" => {
            println!("{message}");
            Ok(())
        }
        Err(message) => Err(message),
    };
    if let Err(message) = result {
        eprintln!("chat-rs: {message}");
        std::process::exit(1);
    }
}

fn serve() -> Result<(), String> {
    let mut server = ChatServer::seeded();
    let mut conn = Stdio;
    r9_9p::serve(&mut conn, &mut server).map_err(|err| format!("serve /mnt/chat: {err}"))
}

fn client(options: Options) -> Result<(), String> {
    let server = ChatServer::seeded();
    let (mut client, _handle) = loopback(server, &options.user)?;
    let principal = Principal::from_uname(options.user.as_bytes());

    if let Some(ref body) = options.send {
        let room = options.room.clone().unwrap_or_else(|| String::from("lobby"));
        client.post(&room, body)?;
    }

    let mut ui = ChatWorkspace::new(principal, 1024, 720);
    refresh(&mut client, &mut ui, options.room.as_deref())?;

    let scene = ui.build_scene();
    println!(
        "chat-rs: user={} room={} rooms={} messages={} scene-primitives={}",
        options.user,
        ui.active_room_name().unwrap_or("-"),
        ui.rooms.len(),
        ui.active_messages().len(),
        scene.len()
    );

    if options.gui {
        match show_gui(&ui) {
            Ok(()) => {}
            Err(err) => {
                println!("chat-rs: graphical presenter unavailable ({err}); scene stays headless")
            }
        }
    }

    if options.send.is_some() {
        return Ok(());
    }

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        print!("chat> ");
        let _ = io::stdout().flush();
        let Some(line) = lines.next() else { break };
        let line = line.map_err(|err| format!("read command: {err}"))?;
        let command = line.trim();
        if command.is_empty() {
            continue;
        }
        let mut words = command.splitn(2, char::is_whitespace);
        match words.next().unwrap_or("") {
            "quit" | "q" | "exit" => break,
            "help" | "?" => {
                println!("rooms | select <room> | say <text> | refresh | quit");
            }
            "rooms" => {
                for room in &ui.rooms {
                    println!(
                        "{} {} members={} messages={}{}",
                        room.info.name,
                        room.info.mode.as_str(),
                        room.info.members.len(),
                        room.info.messages,
                        if room.denied { " denied" } else { "" }
                    );
                }
            }
            "select" => {
                let room = words.next().unwrap_or("").trim();
                if !ui.select_room(room) {
                    println!("no such room: {room}");
                }
                load_room(&mut client, &mut ui, room)?;
            }
            "say" => {
                let body = words.next().unwrap_or("").trim();
                if body.is_empty() {
                    continue;
                }
                match ui.active_room_name().map(str::to_owned) {
                    Some(room) => match client.post(&room, body) {
                        Ok(()) => load_room(&mut client, &mut ui, &room)?,
                        Err(err) => println!("post failed: {err}"),
                    },
                    None => println!("no active room"),
                }
            }
            "refresh" => {
                let room = ui.active_room_name().map(str::to_owned);
                refresh(&mut client, &mut ui, room.as_deref())?;
            }
            other => println!("unknown command: {other}"),
        }
        println!(
            "room={} messages={} scene-primitives={}",
            ui.active_room_name().unwrap_or("-"),
            ui.active_messages().len(),
            ui.build_scene().len()
        );
    }
    Ok(())
}

fn refresh(
    client: &mut ChatClient,
    ui: &mut ChatWorkspace,
    wanted: Option<&str>,
) -> Result<(), String> {
    let rooms = match client.list_rooms() {
        Ok(rooms) => rooms,
        Err(err) => {
            ui.status = Some(err);
            return Ok(());
        }
    };
    ui.set_rooms(rooms);
    if let Some(room) = wanted {
        ui.select_room(room);
    }
    let active = ui.active_room_name().map(str::to_owned);
    if let Some(room) = active {
        load_room(client, ui, &room)?;
    }
    Ok(())
}

fn load_room(client: &mut ChatClient, ui: &mut ChatWorkspace, room: &str) -> Result<(), String> {
    match client.transcript(room) {
        Ok(messages) => {
            ui.set_transcript(room, messages);
            ui.scroll = ui.active_messages().len().saturating_sub(1);
        }
        Err(err) => ui.mark_denied(room, err),
    }
    Ok(())
}

/// Open the chat window and keep it live on the active theme.  The window
/// runs on its own thread so the stdin client loop can continue; each valid
/// config change redraws the scene with the new shared theme.
fn show_gui(ui: &ChatWorkspace) -> Result<(), String> {
    let workspace = ui.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("chat-gui".into())
        .spawn(move || run_gui_session(workspace, ready_tx))
        .map_err(|err| format!("spawn chat-gui: {err}"))?;
    ready_rx.recv().map_err(|_| String::from("chat-gui thread exited before opening a window"))?
}

fn run_gui_session(mut ui: ChatWorkspace, ready: std::sync::mpsc::Sender<Result<(), String>>) {
    let platform = match R9Platform::new("chat-rs") {
        Ok(platform) => platform,
        Err(err) => {
            let _ = ready.send(Err(err.to_string()));
            return;
        }
    };
    let window = match platform.open_window(WindowOptions::new(
        "chat-rs",
        ui.width as u32,
        ui.height as u32,
    )) {
        Ok(window) => window,
        Err(err) => {
            let _ = ready.send(Err(err.to_string()));
            return;
        }
    };
    let mut watcher = ThemeWatcher::active();
    // A valid active config selects the startup theme; a missing or invalid
    // config keeps the classic default already in the workspace.
    poll_theme(&mut ui, &mut watcher);
    if let Err(err) = window.draw(&ui.build_scene()) {
        let _ = ready.send(Err(err.to_string()));
        return;
    }
    let _ = ready.send(Ok(()));
    loop {
        std::thread::sleep(DEFAULT_POLL_INTERVAL);
        if poll_theme(&mut ui, &mut watcher) && window.draw(&ui.build_scene()).is_err() {
            break;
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
