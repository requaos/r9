//! The `wctl` verb language: parsing and executing Plan 9 `rio` window
//! control plus r9's `bind-gpu`, `vdesk`, `sticky`, `nofocus` and `strut`
//! extensions.

use r9_draw::geom::Rectangle;

use crate::vdesk::StrutEdge;
use crate::window::{WinId, WindowManager};

/// One parsed `wctl` verb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WctlVerb {
    /// Create a child window, with an optional `-r` geometry.
    New(String),
    /// Set the outer rectangle.
    Resize(Rectangle),
    /// Move keeping the size.
    Move {
        /// The new left edge, if given.
        minx: Option<i32>,
        /// The new top edge, if given.
        miny: Option<i32>,
    },
    /// Hide the window.
    Hide,
    /// Show and focus the window.
    Unhide,
    /// Make the window current.
    Current,
    /// Raise the window.
    Top,
    /// Lower the window.
    Bottom,
    /// Delete the window.
    Delete,
    /// Scroll the console with the wheel.
    Scroll,
    /// Leave wheel events to the client.
    NoScroll,
    /// Set the title.
    Label(String),
    /// Bind an external `#G` surface.
    BindGpu {
        /// The Venus resource id.
        gpu_res_id: u32,
        /// Texture width.
        width: u32,
        /// Texture height.
        height: u32,
    },
    /// Move the window to a local desktop.
    Vdesk(u32),
    /// Pin the window to every desktop.
    Sticky(bool),
    /// Let clicks focus the window.
    Focusable(bool),
    /// Reserve a dock strip.
    Strut {
        /// The edge.
        edge: StrutEdge,
        /// Thickness in pixels.
        px: u32,
    },
    /// Reload the active desktop configuration (the menu `Reload` action).
    Reload,
}

/// What executing a `wctl` script did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WctlOutcome {
    /// Windows created by `new`.
    pub created: Vec<WinId>,
    /// Whether the target window was deleted.
    pub closed: bool,
}

impl WindowManager {
    /// Execute newline-delimited `wctl` commands for `wid`.
    pub fn execute_wctl(&mut self, wid: WinId, text: &str) -> Result<WctlOutcome, String> {
        let verbs = parse_wctl(text)?;
        let mut outcome = WctlOutcome::default();
        for verb in verbs {
            if !self.windows().contains_key(&wid) {
                return Err(format!("window {wid} does not exist"));
            }
            match verb {
                WctlVerb::New(spec) => {
                    let label = format!("client-{}", self.windows().len() + 1);
                    let id = self.alloc_window(&label, &spec);
                    outcome.created.push(id);
                }
                WctlVerb::Resize(rect) => self.set_geometry(wid, rect),
                WctlVerb::Move { minx, miny } => {
                    let Some(window) = self.window(wid) else { continue };
                    let rect = window.rect;
                    let x = minx.unwrap_or(rect.min.x);
                    let y = miny.unwrap_or(rect.min.y);
                    self.set_geometry(
                        wid,
                        Rectangle::from_coords(x, y, x + rect.dx(), y + rect.dy()),
                    );
                }
                WctlVerb::Hide => self.hide_window(wid),
                WctlVerb::Unhide | WctlVerb::Current | WctlVerb::Top => self.focus_and_raise(wid),
                WctlVerb::Bottom => self.lower(wid),
                WctlVerb::Delete => {
                    self.close_window(wid);
                    outcome.closed = true;
                }
                WctlVerb::Scroll => {
                    if let Some(window) = self.window_mut(wid) {
                        window.scrolling = true;
                    }
                }
                WctlVerb::NoScroll => {
                    if let Some(window) = self.window_mut(wid) {
                        window.scrolling = false;
                    }
                }
                WctlVerb::Label(label) => {
                    if let Some(window) = self.window_mut(wid) {
                        window.label = label;
                        window.dirty = true;
                    }
                }
                WctlVerb::BindGpu { gpu_res_id, width, height } => {
                    if let Some(window) = self.window_mut(wid) {
                        window.bind_gpu(gpu_res_id, width, height);
                    }
                }
                WctlVerb::Vdesk(slot) => self.move_to_vdesk(wid, slot)?,
                WctlVerb::Sticky(sticky) => self.set_sticky(wid, sticky),
                WctlVerb::Focusable(focusable) => self.set_focusable(wid, focusable),
                WctlVerb::Strut { edge, px } => self.vdesk.set_strut(wid, edge, px),
                // Reload is a desktop-level action handled by the native
                // WinDev notice path; the window manager itself has nothing
                // to change.
                WctlVerb::Reload => {}
            }
        }
        Ok(outcome)
    }
}

/// Parse a `wctl` script.  An empty script is an empty list; a bad verb is
/// an error and nothing is executed.
pub fn parse_wctl(text: &str) -> Result<Vec<WctlVerb>, String> {
    let mut verbs = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        verbs.push(parse_verb(line)?);
    }
    Ok(verbs)
}

fn parse_verb(line: &str) -> Result<WctlVerb, String> {
    let (verb, rest) = match line.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb, rest.trim()),
        None => (line, ""),
    };
    match verb {
        "new" => Ok(WctlVerb::New(rest.to_owned())),
        "resize" => parse_rect_flags(rest)
            .map(WctlVerb::Resize)
            .ok_or_else(|| String::from("bad resize geometry")),
        "move" => {
            let mut minx = None;
            let mut miny = None;
            let mut tokens = rest.split_whitespace();
            while let Some(token) = tokens.next() {
                match token {
                    "-minx" | "-x" => {
                        minx = Some(
                            tokens
                                .next()
                                .ok_or("missing -minx value")?
                                .parse()
                                .map_err(|_| String::from("bad -minx value"))?,
                        );
                    }
                    "-miny" | "-y" => {
                        miny = Some(
                            tokens
                                .next()
                                .ok_or("missing -miny value")?
                                .parse()
                                .map_err(|_| String::from("bad -miny value"))?,
                        );
                    }
                    _ => return Err(format!("bad move flag: {token}")),
                }
            }
            Ok(WctlVerb::Move { minx, miny })
        }
        "hide" => Ok(WctlVerb::Hide),
        "unhide" => Ok(WctlVerb::Unhide),
        "current" => Ok(WctlVerb::Current),
        "top" => Ok(WctlVerb::Top),
        "bottom" => Ok(WctlVerb::Bottom),
        "delete" => Ok(WctlVerb::Delete),
        "scroll" => Ok(WctlVerb::Scroll),
        "noscroll" => Ok(WctlVerb::NoScroll),
        "label" => Ok(WctlVerb::Label(rest.to_owned())),
        "bind-gpu" => {
            let mut tokens = rest.split_whitespace();
            let gpu_res_id = parse_u32(tokens.next(), "gpu_res_id")?;
            let width = parse_u32(tokens.next(), "width")?;
            let height = parse_u32(tokens.next(), "height")?;
            if tokens.next().is_some() {
                return Err("too many bind-gpu arguments".into());
            }
            Ok(WctlVerb::BindGpu { gpu_res_id, width, height })
        }
        "vdesk" => {
            let slot = rest
                .split_whitespace()
                .next()
                .ok_or("missing vdesk id")?
                .parse()
                .map_err(|_| String::from("bad vdesk id"))?;
            Ok(WctlVerb::Vdesk(slot))
        }
        "sticky" => Ok(WctlVerb::Sticky(true)),
        "unsticky" => Ok(WctlVerb::Sticky(false)),
        "nofocus" => Ok(WctlVerb::Focusable(false)),
        "focusable" => Ok(WctlVerb::Focusable(true)),
        "strut" => {
            let mut tokens = rest.split_whitespace();
            let edge = match tokens.next() {
                Some("top") => StrutEdge::Top,
                Some("bottom") => StrutEdge::Bottom,
                _ => return Err("strut requires top or bottom".into()),
            };
            let px = parse_u32(tokens.next(), "strut px")?;
            Ok(WctlVerb::Strut { edge, px })
        }
        "reload" => Ok(WctlVerb::Reload),
        other => Err(format!("unrecognized wctl verb: {other}")),
    }
}

fn parse_u32(value: Option<&str>, what: &str) -> Result<u32, String> {
    value.ok_or_else(|| format!("missing {what}"))?.parse().map_err(|_| format!("bad {what}"))
}

/// Parse `-r x0 y0 x1 y1` or `-minx x -miny y -dx w -dy h` as the window
/// manager and `/dev/wsys/new` accept them.
pub fn parse_rect_flags(spec: &str) -> Option<Rectangle> {
    let tokens: Vec<&str> = spec.split_whitespace().collect();
    let mut i = 0;
    let mut minx = 96i32;
    let mut miny = 80i32;
    let mut maxx = None;
    let mut maxy = None;
    let mut dx = None;
    let mut dy = None;

    while i < tokens.len() {
        match tokens[i] {
            "-r" if i + 4 < tokens.len() => {
                let x0 = tokens[i + 1].parse().ok()?;
                let y0 = tokens[i + 2].parse().ok()?;
                let x1 = tokens[i + 3].parse().ok()?;
                let y1 = tokens[i + 4].parse().ok()?;
                return Some(Rectangle::from_coords(x0, y0, x1, y1).canonical());
            }
            "-minx" if i + 1 < tokens.len() => {
                minx = tokens[i + 1].parse().ok()?;
                i += 2;
            }
            "-miny" if i + 1 < tokens.len() => {
                miny = tokens[i + 1].parse().ok()?;
                i += 2;
            }
            "-dx" if i + 1 < tokens.len() => {
                dx = tokens[i + 1].parse::<i32>().ok();
                i += 2;
            }
            "-dy" if i + 1 < tokens.len() => {
                dy = tokens[i + 1].parse::<i32>().ok();
                i += 2;
            }
            "-maxx" if i + 1 < tokens.len() => {
                maxx = tokens[i + 1].parse::<i32>().ok();
                i += 2;
            }
            "-maxy" if i + 1 < tokens.len() => {
                maxy = tokens[i + 1].parse::<i32>().ok();
                i += 2;
            }
            _ => i += 1,
        }
    }
    match (dx, dy, maxx, maxy) {
        (Some(w), Some(h), _, _) if w > 0 && h > 0 => {
            Some(Rectangle::from_coords(minx, miny, minx + w, miny + h))
        }
        (_, _, Some(x1), Some(y1)) if x1 > minx && y1 > miny => {
            Some(Rectangle::from_coords(minx, miny, x1, y1))
        }
        _ => None,
    }
}
