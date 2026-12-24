//! `acme`: a rio client drawing in its window, serving `/mnt/acme` on an
//! internal pipe for the commands it runs.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("acme phase-12");
        return;
    }
    if let Err(err) = gui::run(&args) {
        eprintln!("acme: {err}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "r9"))]
mod gui {
    use std::io;

    pub fn run(_args: &[String]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "acme runs in an r9 rio window"))
    }
}

#[cfg(target_os = "r9")]
mod gui {
    use std::cell::RefCell;
    use std::fs::File;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;

    use acme::app::{App, Host, Input, Step, WindowSurface, open_window_mouse};
    use acme::{AcmeFont, AcmeFs, WinId, exec, srv};
    use r9_draw::input::Keyboardctl;
    use r9_draw::{Display, FsDrawTransport, Rectangle};
    use r9_gpui::theme::{DEFAULT_POLL_INTERVAL, Theme, ThemeWatcher};
    use r9_gpui::{FsWsysBackend, R9Display, R9Window};

    type Notify = Arc<dyn Fn() + Send + Sync>;

    struct LiveHost {
        display: Rc<RefCell<Display<FsDrawTransport>>>,
        surface: Rc<WindowSurface<FsDrawTransport>>,
        backend: Rc<FsWsysBackend>,
        win_id: u32,
        client: Arc<File>,
        fs: Arc<Mutex<AcmeFs>>,
        notify: Notify,
    }

    impl Host for LiveHost {
        fn reattach(&mut self) -> io::Result<Rectangle> {
            self.display.borrow_mut().reattach_winname()
        }

        fn window(&mut self, rect: Rectangle) -> R9Window {
            let display = R9Display::from_rect(self.win_id, rect);
            R9Window::new(self.win_id, display, self.backend.clone(), self.surface.clone(), None)
        }

        fn run(&mut self, win: Option<WinId>, command: &str) {
            let dir = {
                let fs = self.fs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                win.and_then(|win| fs.docs.get(&win))
                    .and_then(|doc| Path::new(&doc.path).parent().map(Path::to_path_buf))
                    .filter(|dir| !dir.as_os_str().is_empty())
            };
            exec::run(
                command.to_string(),
                dir,
                self.client.clone(),
                self.fs.clone(),
                self.notify.clone(),
            );
        }
    }

    // The device is opened in its reader thread; a failed open ends acme.
    fn spawn_reader<S: 'static, O>(
        name: &str,
        tx: mpsc::Sender<Input>,
        open: O,
        read: fn(&mut S) -> io::Result<Input>,
    ) -> io::Result<()>
    where
        O: FnOnce() -> io::Result<S> + Send + 'static,
    {
        let label = name.to_string();
        thread::Builder::new().name(label.clone()).spawn(move || {
            let mut source = match open() {
                Ok(source) => source,
                Err(err) => return eprintln!("acme: {label}: {err}"),
            };
            while let Ok(input) = read(&mut source) {
                if tx.send(input).is_err() {
                    break;
                }
            }
        })?;
        Ok(())
    }

    pub fn run(args: &[String]) -> io::Result<()> {
        let display = Display::<FsDrawTransport>::connect()?;
        let rect = display.screen_rect();
        let display = Rc::new(RefCell::new(display));

        let mut model = AcmeFs::new(Rectangle::from_coords(0, 0, rect.dx(), rect.dy()));
        let mut font_path = None;
        let mut files: Vec<&String> = Vec::new();
        let mut words = args.iter();
        while let Some(arg) = words.next() {
            match arg.as_str() {
                "-f" => font_path = words.next().map(String::as_str),
                flag if flag.starts_with('-') => {}
                _ => files.push(arg),
            }
        }
        let theme = Theme::load_active();
        let (font, warning) = AcmeFont::for_theme(&theme, font_path);
        if let Some(warning) = warning {
            eprintln!("acme: {warning}");
        }
        model.layout.set_metrics(font.width(), font.height());
        if files.is_empty() {
            model.new_window();
        }
        for file in files {
            let col = model.layout.default_column();
            model.open_path(col, file, None);
        }
        if let Ok(dir) = std::env::current_dir() {
            model.wdir = dir.display().to_string();
        }
        // Harvey acme.c: plumbopen("edit", OREAD|OCEXEC) and ("send", OWRITE|OCEXEC).
        let plumbedit = r9_plumb::open("edit", r9_plumb::OREAD | r9_plumb::OCEXEC).ok();
        if let Ok(mut send) = r9_plumb::open("send", r9_plumb::OWRITE | r9_plumb::OCEXEC) {
            model.plumbsend = Some(Box::new(move |m| r9_plumb::send(&mut send, m).is_ok()));
        }
        let fs = Arc::new(Mutex::new(model));

        let (tx, rx) = mpsc::channel();
        if let Some(mut edit) = plumbedit {
            let (fs, tx) = (fs.clone(), tx.clone());
            thread::Builder::new().name("plumbproc".into()).spawn(move || {
                while let Some(m) = r9_plumb::recv(&mut edit) {
                    fs.lock().unwrap_or_else(|p| p.into_inner()).pending_plumb.push_back(m);
                    if tx.send(Input::Changed).is_err() {
                        break;
                    }
                }
            })?;
        }
        // fsysinit: the server end is served here, the client end mounted by commands.
        let (server_end, client_end) = io::pipe()?;
        let changed = tx.clone();
        let notify: Notify = Arc::new(move || {
            let _ = changed.send(Input::Changed);
        });
        let server_notify = notify.clone();
        let server_rx = File::from(OwnedFd::from(server_end));
        let server_tx = server_rx.try_clone()?;
        srv::spawn_server(fs.clone(), server_rx, server_tx, Box::new(move || server_notify()))?;

        let theme_tx = tx.clone();
        spawn_reader(
            "mouse",
            tx.clone(),
            || open_window_mouse(|path| File::open(path)),
            |mouse| mouse.read().map(Input::Mouse),
        )?;
        spawn_reader("keyboard", tx, Keyboardctl::open, |keys| keys.read_rune().map(Input::Key))?;
        // Follow the active desktop config on a background thread so the
        // blocking receive below wakes on theme/font changes.
        let _watcher =
            ThemeWatcher::active().spawn_background(DEFAULT_POLL_INTERVAL, move |theme| {
                let _ = theme_tx.send(Input::Theme(theme));
            });

        let win_id = std::fs::read_to_string("/dev/winid")
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0);
        let host = LiveHost {
            surface: Rc::new(WindowSurface::new(display.clone())),
            display,
            backend: Rc::new(FsWsysBackend::new()),
            win_id,
            client: Arc::new(File::from(OwnedFd::from(client_end))),
            fs: fs.clone(),
            notify,
        };
        let mut app = App::with_theme_font(fs, host, rect, Rc::new(font), theme);
        app.set_explicit_font(font_path.is_some());
        draw(&app);
        while let Ok(first) = rx.recv() {
            let mut redraw = false;
            for input in std::iter::once(first).chain(rx.try_iter()) {
                match app.dispatch(input)? {
                    Step::Quit => return Ok(()),
                    Step::Redraw => redraw = true,
                    Step::Idle => {}
                }
            }
            if redraw {
                draw(&app);
            }
        }
        Ok(())
    }

    fn draw(app: &App<LiveHost>) {
        if let Err(err) = app.draw() {
            eprintln!("acme: draw: {err:?}");
        }
    }
}
