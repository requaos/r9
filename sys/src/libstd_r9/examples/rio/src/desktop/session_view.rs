//! Keep the compositor and its window servers alive while the physical viewer changes.
use super::*;
use std::fs::OpenOptions;

const VIEW: &str = "#¤/view";
const SESSIONS: &str = "#¤/sessions";

fn post(file: &str, line: &str) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).open(file)?;
    if f.write(line.as_bytes())? != line.len() {
        return Err(io::Error::other("short session write"));
    }
    Ok(())
}

struct View {
    name: String,
    ready: bool,
    generation: u64,
    image: r9_draw::Image,
    rect: Rectangle,
    full: bool,
}

impl View {
    fn close_box(&self) -> Rectangle {
        let r = self.rect;
        Rectangle::from_coords(r.max.x - 16, r.min.y - 18, r.max.x, r.min.y - 2)
    }
}

pub(super) struct Seat {
    pub(super) virtual_only: bool,
    generation: u64,
    target: Option<r9_draw::Image>,
    announce: bool,
    views: BTreeMap<String, View>,
    focus: Option<String>,
    ctl: File,
    buf: Vec<u8>,
    local: bool,
    pressed: bool,
    changed: bool,
}

impl Seat {
    pub(super) fn open(virtual_only: bool) -> io::Result<Self> {
        post(VIEW, "serve")?;
        if virtual_only {
            let identity = std::fs::read_to_string("#c/principal")?;
            let sid = identity
                .split_ascii_whitespace()
                .find_map(|w| w.strip_prefix("sid="))
                .ok_or_else(|| io::Error::other("missing login"))?;
            post(SESSIONS, &format!("detach {sid} 1"))?;
        }
        Ok(Self {
            virtual_only,
            generation: 0,
            target: None,
            announce: false,
            views: BTreeMap::new(),
            focus: None,
            ctl: File::open(VIEW)?,
            buf: vec![0; 16384],
            local: !virtual_only,
            pressed: false,
            changed: false,
        })
    }

    /// Sync the session view controls. Returns true when the view state
    /// changed or invalidated the scene and a complete frame should be requested.
    pub(super) fn sync(
        &mut self,
        display: &mut Display<FsDrawTransport>,
        dev: &mut DeviceSurface,
        presenter: &mut FullScenePresenter,
        desktop: &mut WindowedDesktop,
        batch: &mut Vec<InputEvent>,
        at: u64,
    ) -> io::Result<bool> {
        let n = self.ctl.read(&mut self.buf)?;
        let mut changed = false;
        let data = std::str::from_utf8(&self.buf[..n]).map_err(io::Error::other)?;
        let mut lines = data.lines();
        let invalid = || io::Error::other("invalid session event");
        let mut state = lines.next().ok_or_else(invalid)?.split_ascii_whitespace();
        if state.next() != Some("self") {
            return Err(invalid());
        }
        let generation = state.next().and_then(|s| s.parse::<u64>().ok()).ok_or_else(invalid)?;
        let mode = state.next().ok_or_else(invalid)?;
        let name = state.next().ok_or_else(invalid)?;
        let screen = display.screen_rect();
        if generation != self.generation {
            self.target = None;
            self.announce = false;
            self.pressed = false;
            desktop.cancel_pointer();
            let _ = desktop.reconcile_ornaments(at);
            self.local = !self.virtual_only && mode == "local";
            dev.offscreen = !self.local;
            if !self.local && !self.virtual_only {
                display.fill_screen(screen, Color::BLACK)?;
                display.flush()?;
            }
            presenter.invalidate_all();
            self.generation = generation;
            changed = true;
            eprintln!("rio: session generation={generation} mode={mode}");
        }
        if self.target.is_none() && name != "-" {
            let image = display.view_image(name)?;
            desktop.resize_screen(image.rect());
            let _ = desktop.reconcile_ornaments(at);
            dev.resize(display, image.rect())?;
            self.target = Some(image);
            self.announce = true;
            presenter.invalidate_all();
            changed = true;
        }
        if !self.local {
            batch
                .retain(|event| !matches!(event, InputEvent::Rune(_) | InputEvent::Pointer { .. }));
        }
        let mut present = Vec::new();
        for line in lines {
            let words = line.split_ascii_whitespace().collect::<Vec<_>>();
            match words.as_slice() {
                ["child", sid, generation, mode, status] => {
                    let generation = generation.parse::<u64>().map_err(io::Error::other)?;
                    present.push((*sid, generation));
                    if let Some(view) = self.views.get_mut(*sid)
                        && view.generation == generation
                    {
                        if !view.ready && *status == "ready" {
                            view.ready = true;
                            self.focus = Some(sid.to_string());
                            self.changed = true;
                            changed = true;
                            let _ = desktop.reconcile_ornaments(at);
                            eprintln!(
                                "rio: linked {mode} generation={generation} {}x{}",
                                view.rect.dx(),
                                view.rect.dy()
                            );
                        }
                        continue;
                    }
                    if let Some(old) = self.views.remove(*sid) {
                        display.unpublish_named(&old.image, &old.name)?;
                    }
                    let full = *mode == "fullscreen";
                    let r = if full {
                        screen
                    } else {
                        Rectangle::from_coords(0, 0, screen.dx() * 3 / 4, screen.dy() * 3 / 4)
                    };
                    let image = display.alloc_image(r, RGBA32, false, Color::BLACK)?;
                    let mut bytes = [0; 16];
                    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
                    let name = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
                    display.publish_named(&image, &name)?;
                    if post(VIEW, &format!("offer {sid} {generation} {name}")).is_err() {
                        display.unpublish_named(&image, &name)?;
                        continue;
                    }
                    let x = (screen.dx() - r.dx()).max(0) / 2;
                    let y = (screen.dy() - r.dy()).max(0) / 2;
                    let rect = Rectangle::from_coords(x, y, x + r.dx(), y + r.dy());
                    self.views.insert(
                        sid.to_string(),
                        View { generation, image, rect, full, name, ready: false },
                    );
                    let _ = desktop.reconcile_ornaments(at);
                    presenter.invalidate_all();
                    changed = true;
                }
                ["key", code] => {
                    if let Some(key) = code.parse().ok().and_then(char::from_u32) {
                        batch.push(InputEvent::Rune(key));
                    }
                }
                ["mouse", x, y, b, t] => {
                    let (Ok(x), Ok(y), Ok(buttons), Ok(msec)) =
                        (x.parse(), y.parse(), b.parse(), t.parse())
                    else {
                        continue;
                    };
                    let event = MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false };
                    let sample = PointerSample { event, modifiers: None, reset: None, seq: None };
                    batch.push(InputEvent::Pointer { sample, at });
                }
                _ => continue,
            }
        }
        let was = self.views.len();
        for (sid, v) in &self.views {
            if !present.contains(&(sid.as_str(), v.generation)) {
                display.unpublish_named(&v.image, &v.name)?;
            }
        }
        self.views.retain(|sid, v| present.contains(&(sid.as_str(), v.generation)));
        if self.views.len() != was {
            let _ = desktop.reconcile_ornaments(at);
            presenter.invalidate_all();
            changed = true;
            eprintln!("rio: original view restored");
        }
        Ok(changed)
    }

    pub(super) fn forward(&mut self, event: &InputEvent) -> io::Result<bool> {
        let fullscreen =
            self.views.iter().find(|(_, v)| v.full && v.ready).map(|(sid, _)| sid.clone());
        let held = self.pressed;
        if let InputEvent::Pointer { sample, .. } = event {
            self.pressed = sample.event.buttons != 0;
            if !held && self.pressed && fullscreen.is_none() {
                for (sid, v) in self.views.iter().rev() {
                    if v.close_box().contains(sample.event.xy) {
                        post(SESSIONS, &format!("detach {sid} {}", v.generation))?;
                        return Ok(true);
                    }
                }
                self.focus = self
                    .views
                    .iter()
                    .rev()
                    .find(|(_, v)| v.rect.contains(sample.event.xy))
                    .map(|(sid, _)| sid.clone());
            }
        }
        let Some(sid) = fullscreen.as_ref().or(self.focus.as_ref()) else { return Ok(false) };
        let Some(view) = self.views.get(sid) else { return Ok(false) };
        let command = match event {
            InputEvent::Rune('\u{1d}') => {
                let _ = post(SESSIONS, &format!("detach {sid} {}", view.generation));
                return Ok(true);
            }
            InputEvent::Rune(r) => format!("key {}", *r as u32),
            InputEvent::Pointer { sample, .. } if !sample.event.resized => {
                let e = sample.event;
                if !view.full && !held && !view.rect.contains(e.xy) {
                    return Ok(false);
                }
                format!(
                    "mouse {} {} {} {}",
                    e.xy.x - view.rect.min.x,
                    e.xy.y - view.rect.min.y,
                    e.buttons,
                    e.msec
                )
            }
            _ => return Ok(false),
        };
        if post(VIEW, &format!("send {sid} {} {command}", view.generation)).is_err() {
            let _ = post(SESSIONS, &format!("detach {sid} {}", view.generation));
        }
        Ok(true)
    }

    pub(super) fn paint(
        &mut self,
        display: &mut Display<FsDrawTransport>,
        dev: &mut DeviceSurface,
        pointer: Point,
    ) -> io::Result<()> {
        if self.views.is_empty() && self.target.is_none() {
            return Ok(());
        }
        for full in [false, true] {
            for view in self.views.values().filter(|v| v.ready && v.full == full) {
                if self.local {
                    if !full {
                        let r = view.rect;
                        display.fill_screen(
                            Rectangle::from_coords(
                                r.min.x - 2,
                                r.min.y - 2,
                                r.max.x + 2,
                                r.max.y + 2,
                            ),
                            Color::BLACK,
                        )?;
                        display.fill_screen(view.close_box(), Color(0xb83030ff))?;
                    }
                    display.draw_screen(view.rect, &view.image, None, view.image.rect().min)?;
                } else {
                    dev.retained.draw(view.rect, &view.image, None, view.image.rect().min)?;
                }
            }
        }
        if self.local
            && let Some((cursor, img, mask)) = &dev.cursor
        {
            let r = cursor_rect(pointer, cursor, display.screen_rect());
            if !r.is_empty() {
                display.draw_screen(
                    r,
                    img,
                    Some(mask),
                    Point::new(r.min.x - pointer.x, r.min.y - pointer.y),
                )?;
            }
        }
        if let Some(target) = &mut self.target {
            if !dev.dirty && self.views.is_empty() && !self.announce {
                return Ok(());
            }
            target.draw(target.rect(), &dev.retained, None, target.rect().min)?;
            dev.dirty = false;
        }
        display.flush()?;
        if self.announce {
            post(VIEW, &format!("ready {}", self.generation))?;
            self.announce = false;
        }
        if self.changed {
            eprintln!("rio: presented session view");
            self.changed = false;
        }
        Ok(())
    }
}
