//! `r9term-desktop`: a native r9 drawterm.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;

use r9term_desktop::cli::{self, Invocation, Options};
use r9term_desktop::demo::Demo;
use r9term_desktop::host::{DesktopEvent, DesktopHost};
use r9term_desktop::keys::{KeyCode, Modifiers, MouseModifiers, PointerButton, translate_key};
use r9term_desktop::profile::ProfileStore;
use r9term_desktop::session::{SessionConfig, SessionHandle};
use r9term_desktop::surface::DesktopSurface;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

fn main() -> ExitCode {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "r9term-desktop".to_string());
    // Finder and bare `nix run` launches have no connection arguments.
    let args = (args.len() == 0).then(|| "--demo".to_string()).into_iter().chain(args);
    let invocation = match cli::parse(args) {
        Ok(invocation) => invocation,
        Err(error) => {
            eprintln!("r9term-desktop: {error}");
            eprintln!();
            eprintln!("{}", cli::usage(basename(&program)));
            return ExitCode::from(2);
        }
    };
    let result = match invocation {
        Invocation::Help => {
            println!("{}", cli::usage(basename(&program)));
            return ExitCode::SUCCESS;
        }
        Invocation::Version => {
            println!("r9term-desktop {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Invocation::Run(options) => run(options),
        Invocation::Enroll(options) => run_enroll(options),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("r9term-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_enroll(options: cli::EnrollOptions) -> Result<(), String> {
    let store = ProfileStore::from_env().map_err(|error| error.to_string())?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let profile =
        r9term_desktop::enroll::enroll_interactive(&options, &store, &mut input, &mut output)
            .map_err(|error| error.to_string())?;
    drop(input);
    drop(output);
    if options.no_connect {
        return Ok(());
    }
    let config = SessionConfig::from_enrolled_profile(&profile.name, &store)
        .map_err(|error| error.message().to_string())?;
    let run_options = Options {
        host: config.host.clone(),
        port: config.port,
        user: config.uname.clone(),
        domain: config.domain.clone(),
        enrolled_profile: Some(profile.name.clone()),
        width: options.width,
        height: options.height,
        ..Options::default()
    };
    run(run_options)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn run(mut options: Options) -> Result<(), String> {
    let session_config = if options.demo {
        None
    } else {
        let config =
            SessionConfig::from_options(&options).map_err(|error| error.message().to_string())?;
        if matches!(config.login, r9term_desktop::session::Login::Enrolled(_)) {
            options.host = config.host.clone();
            options.port = config.port;
            options.user = config.uname.clone();
            options.domain = config.domain.clone();
        }
        Some(config)
    };

    let event_loop = EventLoop::<DesktopEvent>::with_user_event()
        .build()
        .map_err(|error| format!("event loop: {error}"))?;
    let proxy = event_loop.create_proxy();
    let host = Arc::new(DesktopHost::new(options.width, options.height, Some(proxy)));
    let session =
        session_config.map(|config| SessionHandle::spawn(config, host.clone(), host.frames()));

    let mut app = DesktopApp {
        options,
        host,
        session,
        window: None,
        surface: None,
        demo: None,
        modifiers: ModifiersState::empty(),
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop.run_app(&mut app).map_err(|error| format!("event loop: {error}"))
}

struct DesktopApp {
    options: Options,
    host: Arc<DesktopHost>,
    session: Option<SessionHandle>,
    window: Option<Arc<Window>>,
    surface: Option<DesktopSurface>,
    demo: Option<Demo>,
    modifiers: ModifiersState,
}

impl ApplicationHandler<DesktopEvent> for DesktopApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(title(&self.options))
            .with_inner_size(LogicalSize::new(self.options.width, self.options.height))
            .with_min_inner_size(LogicalSize::new(320, 200));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                eprintln!("r9term-desktop: window: {error}");
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let surface = match DesktopSurface::new(window.clone(), size.width, size.height) {
            Ok(surface) => surface,
            Err(error) => {
                eprintln!("r9term-desktop: surface: {error}");
                event_loop.exit();
                return;
            }
        };
        self.surface = Some(surface);
        self.window = Some(window.clone());
        if self.options.demo {
            self.demo = Some(Demo::new(self.options.width, self.options.height));
            self.refresh_demo();
        }
        window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window.as_ref().is_none_or(|window| window.id() != window_id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                if let Some(session) = self.session.as_mut() {
                    session.stop();
                }
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(surface) = self.surface.as_mut() {
                    surface.resize(size.width, size.height);
                }
                self.host.resize(size.width, size.height);
                if let Some(demo) = self.demo.as_mut() {
                    demo.resize(size.width, size.height);
                    demo.refresh(&self.host);
                }
                self.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(window) = self.window.as_ref() {
                    let size = window.inner_size();
                    if let Some(surface) = self.surface.as_mut() {
                        surface.resize(size.width, size.height);
                    }
                    self.host.resize(size.width, size.height);
                    if let Some(demo) = self.demo.as_mut() {
                        demo.resize(size.width, size.height);
                        demo.refresh(&self.host);
                    }
                    self.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.present(),
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    self.key(event_loop, &event);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.host.pointer_moved(position.x as i32, position.y as i32);
                self.after_pointer();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Some(PointerButton::Left),
                    MouseButton::Middle => Some(PointerButton::Middle),
                    MouseButton::Right => Some(PointerButton::Right),
                    MouseButton::Back | MouseButton::Forward | MouseButton::Other(_) => None,
                };
                if let Some(button) = button {
                    match state {
                        ElementState::Pressed => self.host.pointer_pressed(
                            button,
                            MouseModifiers {
                                option: self.modifiers.alt_key(),
                                command: self.modifiers.super_key(),
                            },
                        ),
                        ElementState::Released => self.host.pointer_released(button),
                    }
                    self.after_pointer();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let ticks = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                    MouseScrollDelta::PixelDelta(position) => (position.y / 40.0).round() as i32,
                };
                self.host.pointer_scrolled(ticks);
                if let Some(demo) = self.demo.as_mut() {
                    demo.wheel(ticks);
                }
                self.after_pointer();
            }
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: DesktopEvent) {
        match event {
            DesktopEvent::Damage => self.request_redraw(),
            DesktopEvent::SessionInfo(info) => {
                println!("r9term: connected {info}");
                if let Some(window) = self.window.as_ref() {
                    window.set_title(&format!("r9term — {}", self.options.host));
                }
            }
            DesktopEvent::SessionError(error) => {
                eprintln!("r9term: session: {error}");
                if let Some(window) = self.window.as_ref() {
                    window.set_title(&format!("r9term — {error}"));
                }
            }
            DesktopEvent::SessionClosed => {
                println!("r9term: session closed");
            }
            DesktopEvent::Notification(line) => {
                println!("r9term: {line}");
            }
        }
    }
}

impl DesktopApp {
    fn key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) {
        let modifiers = Modifiers {
            shift: self.modifiers.shift_key(),
            ctrl: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            logo: self.modifiers.super_key(),
        };
        if modifiers.logo {
            match &event.logical_key {
                Key::Character(text) if text.eq_ignore_ascii_case("q") => {
                    event_loop.exit();
                    return;
                }
                Key::Character(text) if text.eq_ignore_ascii_case("v") => {
                    let text = self.host.clipboard_text();
                    if !text.is_empty() {
                        self.host.paste(&text);
                        if let Some(demo) = self.demo.as_mut() {
                            for rune in text.chars() {
                                demo.key(rune);
                            }
                        }
                        self.refresh_demo();
                    }
                    return;
                }
                _ => {}
            }
        }
        let code = key_code(&event.logical_key);
        let Some(rune) = translate_key(event.text.as_deref(), code, modifiers) else {
            return;
        };
        self.host.key_stroke(rune);
        if let Some(demo) = self.demo.as_mut() {
            demo.key(rune);
        }
        if self.demo.is_some() {
            self.refresh_demo();
        }
    }

    fn after_pointer(&mut self) {
        let pointer = self.host.pointer();
        let position = pointer.position();
        if let Some(demo) = self.demo.as_mut() {
            demo.pointer(position.x, position.y, pointer.buttons());
            self.refresh_demo();
        }
    }

    fn refresh_demo(&mut self) {
        let Some(demo) = self.demo.as_mut() else { return };
        demo.refresh(&self.host);
        self.request_redraw();
    }

    fn present(&mut self) {
        let Some(surface) = self.surface.as_mut() else { return };
        if let Some(frame) = self.host.frames().take() {
            surface.present(frame.width, frame.height, &frame.rgba);
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }
}

fn key_code(key: &Key) -> KeyCode {
    match key {
        Key::Character(text) => text.chars().next().map_or(KeyCode::Named(0), KeyCode::Char),
        Key::Named(NamedKey::Enter) => KeyCode::Enter,
        Key::Named(NamedKey::Tab) => KeyCode::Tab,
        Key::Named(NamedKey::Escape) => KeyCode::Escape,
        Key::Named(NamedKey::Backspace) => KeyCode::Backspace,
        Key::Named(NamedKey::Delete) => KeyCode::Delete,
        Key::Named(NamedKey::Insert) => KeyCode::Insert,
        Key::Named(NamedKey::Space) => KeyCode::Char(' '),
        Key::Named(NamedKey::ArrowUp) => KeyCode::Arrow(0),
        Key::Named(NamedKey::ArrowDown) => KeyCode::Arrow(1),
        Key::Named(NamedKey::ArrowLeft) => KeyCode::Arrow(2),
        Key::Named(NamedKey::ArrowRight) => KeyCode::Arrow(3),
        Key::Named(NamedKey::Home) => KeyCode::Named(1),
        Key::Named(NamedKey::End) => KeyCode::Named(2),
        Key::Named(NamedKey::PageUp) => KeyCode::Named(3),
        Key::Named(NamedKey::PageDown) => KeyCode::Named(4),
        Key::Named(NamedKey::F1) => KeyCode::Named(11),
        Key::Named(NamedKey::F2) => KeyCode::Named(12),
        Key::Named(NamedKey::F3) => KeyCode::Named(13),
        Key::Named(NamedKey::F4) => KeyCode::Named(14),
        Key::Named(NamedKey::F5) => KeyCode::Named(15),
        Key::Named(NamedKey::F6) => KeyCode::Named(16),
        Key::Named(NamedKey::F7) => KeyCode::Named(17),
        Key::Named(NamedKey::F8) => KeyCode::Named(18),
        Key::Named(NamedKey::F9) => KeyCode::Named(19),
        Key::Named(NamedKey::F10) => KeyCode::Named(20),
        Key::Named(NamedKey::F11) => KeyCode::Named(21),
        Key::Named(NamedKey::F12) => KeyCode::Named(22),
        _ => KeyCode::Named(0),
    }
}

fn title(options: &Options) -> String {
    if options.demo {
        "r9term — DevDraw demo".to_string()
    } else {
        format!("r9term — {}", options.endpoint())
    }
}
