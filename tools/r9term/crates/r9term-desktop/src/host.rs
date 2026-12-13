//! The desktop platform host for `/mnt/term`.

use std::io::Write;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use r9term_draw::devdraw_srv::Rect;
use r9term_vfs::devs::input::InputHub;
use r9term_vfs::devs::{PlatformHost, SafEntryMeta, SensorSnapshot};
use winit::event_loop::EventLoopProxy;

use crate::keys::{MouseModifiers, PointerButton, PointerState};
use crate::surface::FrameMailbox;

/// An event pushed back to the winit event loop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DesktopEvent {
    /// A new DevDraw frame is waiting in the mailbox.
    Damage,
    /// A session reached its authenticated state.
    SessionInfo(String),
    /// A session failed.
    SessionError(String),
    /// A session closed cleanly.
    SessionClosed,
    /// A desktop notification was requested by `/mnt/term/android/notify`.
    Notification(String),
}

/// The desktop side of the synthetic device tree.
pub struct DesktopHost {
    input: InputHub,
    clipboard: Clipboard,
    frames: std::sync::Arc<FrameMailbox>,
    pointer: Mutex<PointerState>,
    size: Mutex<(u32, u32)>,
    notifications: Mutex<Vec<String>>,
    intents: Mutex<Vec<String>>,
    started: Instant,
}

impl DesktopHost {
    /// Build a host with the system clipboard and an optional event proxy.
    pub fn new(width: u32, height: u32, proxy: Option<EventLoopProxy<DesktopEvent>>) -> Self {
        Self::with_clipboard(width, height, proxy, system_clipboard_available())
    }

    /// Build a host whose clipboard never leaves the process.
    pub fn headless(width: u32, height: u32) -> Self {
        Self::with_clipboard(width, height, None, false)
    }

    /// Build a host with an explicit clipboard policy.
    pub fn with_clipboard(
        width: u32,
        height: u32,
        proxy: Option<EventLoopProxy<DesktopEvent>>,
        system_clipboard: bool,
    ) -> Self {
        let frames = std::sync::Arc::new(FrameMailbox::new());
        if let Some(proxy) = proxy {
            frames.set_proxy(proxy);
        }
        Self {
            input: InputHub::new(),
            clipboard: Clipboard::new(system_clipboard),
            frames,
            pointer: Mutex::new(PointerState::new(0, 0)),
            size: Mutex::new((width.max(1), height.max(1))),
            notifications: Mutex::new(Vec::new()),
            intents: Mutex::new(Vec::new()),
            started: Instant::now(),
        }
    }

    /// The shared `/dev/mouse`, `/dev/cons`, and `/dev/kbd` queues.
    pub fn input(&self) -> &InputHub {
        &self.input
    }

    /// A clone of the input queue for `Term9pServer`.
    pub fn input_handle(&self) -> InputHub {
        self.input.clone()
    }

    /// The frame mailbox the presenter drains.
    pub fn frames(&self) -> std::sync::Arc<FrameMailbox> {
        self.frames.clone()
    }

    /// Monotonic milliseconds since the host was created.
    pub fn msec(&self) -> u32 {
        self.started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32
    }

    /// The last logical size.
    pub fn size(&self) -> (u32, u32) {
        *self.size.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Apply a window resize and tell `/dev/mouse` readers.
    pub fn resize(&self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        {
            let mut size = self.size.lock().unwrap_or_else(|error| error.into_inner());
            if *size == (width, height) {
                return;
            }
            *size = (width, height);
        }
        self.input.notify_resize(width as i32, height as i32, self.msec());
    }

    /// Queue the current size for the first `/dev/mouse` reader.
    pub fn announce_size(&self) {
        let (width, height) = self.size();
        self.input.notify_resize(width as i32, height as i32, self.msec());
    }

    /// Queue one rune to `/dev/cons` and `/dev/kbd`.
    pub fn key_stroke(&self, rune: char) {
        self.input.push_cons_rune(rune);
        self.input.push_kbd_rune(rune);
    }

    /// Queue a pasted string to `/dev/cons` and `/dev/kbd`.
    pub fn paste(&self, text: &str) {
        self.input.push_cons_bytes(text.as_bytes());
        self.input.push_kbd_bytes(text.as_bytes());
    }

    /// Move the pointer and queue the motion edge.
    pub fn pointer_moved(&self, x: i32, y: i32) {
        let record = self.pointer.lock().unwrap_or_else(|error| error.into_inner()).move_to(
            x,
            y,
            self.msec(),
        );
        self.push_pointer(record);
    }

    /// Press a physical button and queue the chord edge.
    pub fn pointer_pressed(&self, button: PointerButton, modifiers: MouseModifiers) {
        let record = self.pointer.lock().unwrap_or_else(|error| error.into_inner()).press(
            button,
            modifiers,
            self.msec(),
        );
        self.push_pointer(record);
    }

    /// Release a physical button and queue the chord edge.
    pub fn pointer_released(&self, button: PointerButton) {
        let record = self
            .pointer
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .release(button, self.msec());
        self.push_pointer(record);
    }

    /// Queue wheel pulses.
    pub fn pointer_scrolled(&self, ticks: i32) {
        let batch = self
            .pointer
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .scroll(ticks, self.msec());
        if !batch.is_empty() {
            self.input.push_mouse_batch(&batch);
        }
    }

    /// The current pointer state.
    pub fn pointer(&self) -> PointerState {
        self.pointer.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// The current system or internal clipboard text.
    pub fn clipboard_text(&self) -> String {
        self.clipboard.get()
    }

    /// Publish a complete RGBA frame and request a redraw.
    pub fn publish_frame(&self, width: u32, height: u32, rgba: &[u8], dirty: &[Rect]) {
        self.frames.publish(width, height, rgba, dirty);
    }

    /// Publish a full-screen frame.
    pub fn publish_full_frame(&self, width: u32, height: u32, rgba: &[u8]) {
        let dirty = [Rect::from_coords(0, 0, width as i32, height as i32)];
        self.publish_frame(width, height, rgba, &dirty);
    }

    /// The notifications written so far.
    pub fn notifications(&self) -> Vec<String> {
        self.notifications.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// The opaque URIs launched so far.
    pub fn intents(&self) -> Vec<String> {
        self.intents.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    fn push_pointer(&self, record: r9term_draw::chord::Plan9MouseRecord) {
        let mut batch = r9term_draw::chord::InlinePacketBatch::empty();
        batch.push(record);
        self.input.push_mouse_batch(&batch);
    }
}

impl PlatformHost for DesktopHost {
    fn get_clipboard(&self) -> Result<String, &'static str> {
        Ok(self.clipboard.get())
    }

    fn set_clipboard(&self, text: &str) -> Result<(), &'static str> {
        self.clipboard.set(text);
        Ok(())
    }

    fn stat_saf_path(&self, _rel_path: &str) -> Result<SafEntryMeta, &'static str> {
        Err("desktop storage is not mounted")
    }

    fn list_saf_dir(&self, _rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
        Err("desktop storage is not mounted")
    }

    fn open_saf_fd(
        &self,
        _rel_path: &str,
        _mode: u8,
        _create: bool,
    ) -> Result<OwnedFd, &'static str> {
        Err("desktop storage is not mounted")
    }

    fn read_sensors(&self) -> SensorSnapshot {
        let timestamp_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        SensorSnapshot { timestamp_ns, battery_pct: 100, charging: 1, ..SensorSnapshot::default() }
    }

    fn capture_jpeg(&self, _lens: &str) -> Result<Vec<u8>, &'static str> {
        Err("desktop host has no camera")
    }

    fn scan_qr_once(&self) -> Result<String, &'static str> {
        Err("desktop host has no camera")
    }

    fn post_notification(&self, title: &str, body: &str) -> Result<(), &'static str> {
        let line = format!("{title}\t{body}");
        self.notifications.lock().unwrap_or_else(|error| error.into_inner()).push(line.clone());
        eprintln!("r9term: notification: {line}");
        self.frames.notify(DesktopEvent::Notification(line));
        Ok(())
    }

    fn launch_intent_uri(&self, uri_or_mime: &str) -> Result<(), &'static str> {
        let uri = uri_or_mime.trim();
        if uri.is_empty() {
            return Err("empty intent URI");
        }
        self.intents.lock().unwrap_or_else(|error| error.into_inner()).push(uri.to_string());
        let command = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        Command::new(command)
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|_| "could not launch the desktop opener")
    }
}

struct Clipboard {
    system: bool,
    text: Mutex<String>,
}

impl Clipboard {
    fn new(system: bool) -> Self {
        Self { system, text: Mutex::new(String::new()) }
    }

    fn get(&self) -> String {
        let cached = self.text.lock().unwrap_or_else(|error| error.into_inner()).clone();
        if !self.system {
            return cached;
        }
        let output = if cfg!(target_os = "macos") {
            Command::new("pbpaste").output()
        } else {
            Command::new("wl-paste").arg("--no-newline").output()
        };
        match output {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout).into_owned();
                *self.text.lock().unwrap_or_else(|error| error.into_inner()) = text.clone();
                text
            }
            _ => cached,
        }
    }

    fn set(&self, text: &str) {
        *self.text.lock().unwrap_or_else(|error| error.into_inner()) = text.to_string();
        if !self.system {
            return;
        }
        let mut command = if cfg!(target_os = "macos") {
            Command::new("pbcopy")
        } else {
            Command::new("wl-copy")
        };
        let Ok(mut child) =
            command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

fn system_clipboard_available() -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    if cfg!(target_os = "linux") {
        return Command::new("wl-copy")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Fid, Handler, OWRITE};
    use r9term_vfs::server::{Node, Term9pServer};

    fn host() -> std::sync::Arc<DesktopHost> {
        std::sync::Arc::new(DesktopHost::headless(80, 24))
    }

    fn server(host: &std::sync::Arc<DesktopHost>) -> Term9pServer<DesktopHost> {
        Term9pServer::new_shared_with_input(host.clone(), host.input_handle())
    }

    fn walk(server: &mut Term9pServer<DesktopHost>, fid: &mut Fid<Node>, names: &[&str]) {
        for name in names {
            server.walk1(fid, name.as_bytes()).unwrap();
        }
    }

    fn open(server: &mut Term9pServer<DesktopHost>, id: u32, path: &[&str], mode: u8) -> Fid<Node> {
        let mut fid = Fid::new(id);
        server.attach(&mut fid, b"glenda", b"").unwrap();
        walk(server, &mut fid, path);
        server.open(&mut fid, mode).unwrap();
        fid
    }

    #[test]
    fn snarf_reads_and_writes_through_the_clipboard() {
        let host = host();
        let mut server = server(&host);
        host.set_clipboard("hello from the host").unwrap();
        let mut snarf = open(&mut server, 1, &["dev", "snarf"], 0);
        let mut buf = [0u8; 64];
        let n = server.read(&mut snarf, 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello from the host");

        let mut writer = open(&mut server, 2, &["dev", "snarf"], OWRITE);
        server.write(&mut writer, 0, b"from remote rio").unwrap();
        assert_eq!(host.get_clipboard().unwrap(), "from remote rio");
    }

    #[test]
    fn mouse_chords_reach_dev_mouse() {
        let host = host();
        let mut server = server(&host);
        let mut mouse = open(&mut server, 1, &["dev", "mouse"], 0);

        host.pointer_moved(40, 80);
        host.pointer_pressed(PointerButton::Left, MouseModifiers::default());
        let mut out = [0u8; 49];
        assert_eq!(server.read(&mut mouse, 0, &mut out).unwrap(), 49);
        assert_eq!(out[0], b'm');
        assert_eq!(std::str::from_utf8(&out[1..13]).unwrap().trim(), "40");
        assert_eq!(std::str::from_utf8(&out[25..37]).unwrap().trim(), "0");
        assert_eq!(server.read(&mut mouse, 0, &mut out).unwrap(), 49);
        assert_eq!(std::str::from_utf8(&out[1..13]).unwrap().trim(), "40");
        assert_eq!(std::str::from_utf8(&out[25..37]).unwrap().trim(), "1");

        host.pointer_released(PointerButton::Left);
        assert_eq!(server.read(&mut mouse, 0, &mut out).unwrap(), 49);
        assert_eq!(std::str::from_utf8(&out[25..37]).unwrap().trim(), "0");
    }

    #[test]
    fn keyboard_runes_reach_cons_and_kbd() {
        let host = host();
        let mut server = server(&host);
        let mut cons = open(&mut server, 1, &["dev", "cons"], 0);
        let mut kbd = open(&mut server, 2, &["dev", "kbd"], 0);
        host.key_stroke('é');
        let mut cons_buf = [0u8; 4];
        let mut kbd_buf = [0u8; 4];
        assert_eq!(server.read(&mut cons, 0, &mut cons_buf).unwrap(), 2);
        assert_eq!(server.read(&mut kbd, 0, &mut kbd_buf).unwrap(), 2);
        assert_eq!(&cons_buf[..2], "é".as_bytes());
        assert_eq!(&kbd_buf[..2], "é".as_bytes());
    }

    #[test]
    fn resize_reaches_dev_mouse_and_updates_the_size() {
        let host = host();
        let mut server = server(&host);
        let mut mouse = open(&mut server, 1, &["dev", "mouse"], 0);
        host.resize(1024, 768);
        assert_eq!(host.size(), (1024, 768));
        let mut out = [0u8; 49];
        assert_eq!(server.read(&mut mouse, 0, &mut out).unwrap(), 49);
        assert_eq!(out[0], b'r');
        assert_eq!(std::str::from_utf8(&out[1..13]).unwrap().trim(), "1024");
    }

    #[test]
    fn notifications_and_intents_are_recorded() {
        let host = host();
        host.post_notification("r9term", "connected").unwrap();
        assert_eq!(host.notifications(), vec!["r9term\tconnected".to_string()]);
        assert!(host.launch_intent_uri("").is_err());
    }
}
