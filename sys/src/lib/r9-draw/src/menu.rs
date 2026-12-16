//! libdraw `menuhit(2)`/`emenuhit`: the pop-up menu a client opens on B2
//! or B3 and tracks while that button stays down.
//!
//! The geometry (`menurect`, `menusel`, placement under the mouse with the
//! last hit item under the cursor, the scrolling form past `MAXUNSCROLL`
//! items) and the button-held tracking follow Harvey's
//! `libdraw/emenuhit.c`.  Painting is left to the caller, which draws
//! [`MenuHit::paint`] with whatever font it measured the items with.

use crate::geom::{Point, Rectangle};
use crate::input::MouseEvent;

/// Outside to text.
pub const MARGIN: i32 = 4;
/// Outside to selection boxes.
pub const BORDER: i32 = 2;
/// Width of the outlining border.
pub const BLACKBORDER: i32 = 2;
/// Extra spacing between lines of text.
pub const VSPACING: i32 = 2;
/// Most entries shown before scrolling turns on.
pub const MAXUNSCROLL: usize = 25;
/// Entries in the scrolling part.
pub const NSCROLL: usize = 20;
/// Width of the scroll bar.
pub const SCROLLWID: i32 = 14;
/// Between text and scroll bar.
pub const GAP: i32 = 4;

/// `allocimagemix(DPalegreen, DWhite)` on a true-colour screen.
pub const MENU_BACK: u32 = 0xEAFFEA;
/// `DDarkgreen`, the highlighted item.
pub const MENU_HIGH: u32 = 0x448844;
/// `DMedgreen`, the outline.
pub const MENU_BORD: u32 = 0x88CC88;
/// Item text.
pub const MENU_TEXT: u32 = 0x000000;
/// Highlighted item text: the background colour.
pub const MENU_HTEXT: u32 = MENU_BACK;

/// A `Menu`: its items and the item last chosen, which opens under the mouse.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Menu {
    pub items: Vec<String>,
    pub lasthit: usize,
}

impl Menu {
    pub fn new<S: AsRef<str>>(items: &[S]) -> Self {
        Self { items: items.iter().map(|s| s.as_ref().to_string()).collect(), lasthit: 0 }
    }
}

/// Where a menu sits on the screen.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MenuLayout {
    /// The whole menu including its border.
    pub menur: Rectangle,
    /// The rectangle holding the item text.
    pub textr: Rectangle,
    /// The scroll bar when the menu scrolls.
    pub scrollr: Option<Rectangle>,
    pub nitem: usize,
    pub nitemdrawn: usize,
    pub font_height: i32,
}

impl MenuLayout {
    fn line(&self) -> i32 {
        self.font_height + VSPACING
    }

    /// `menurect`: the box, including its edge, holding visible item `i`.
    pub fn item_rect(&self, i: usize) -> Rectangle {
        let mut r = self.textr;
        r.min.y += self.line() * i as i32;
        r.max.y = r.min.y + self.line();
        r.inset(BORDER - MARGIN)
    }

    /// `menusel`: the visible item under `p`.
    pub fn sel(&self, p: Point) -> Option<usize> {
        let r = self.textr.inset(MARGIN);
        if !r.contains(p) {
            return None;
        }
        let i = ((p.y - r.min.y) / self.line()) as usize;
        (i < self.nitemdrawn).then_some(i)
    }

    /// Where `paintitem` puts the text of visible item `i`, `width` wide.
    pub fn text_origin(&self, i: usize, width: i32) -> Point {
        Point::new(
            (self.textr.min.x + self.textr.max.x - width) / 2,
            self.textr.min.y + i as i32 * self.line(),
        )
    }
}

/// What one mouse event did to an open menu.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MenuEvent {
    /// The button is still down.
    Tracking,
    /// Released over an item: its index in [`Menu::items`].
    Chosen(usize),
    /// Released outside the items: `emenuhit` returns -1.
    Cancelled,
}

/// One drawing step of the open menu, in screen coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MenuPaint {
    Fill { r: Rectangle, rgb: u32 },
    Border { r: Rectangle, width: i32, rgb: u32 },
    Text { at: Point, text: String, rgb: u32 },
}

/// An open menu tracking one button.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MenuHit {
    mask: i32,
    pub layout: MenuLayout,
    /// The first item shown.
    pub off: usize,
    /// The highlighted visible item, `None` while the mouse is outside.
    pub lasti: Option<usize>,
}

impl MenuHit {
    /// Open `menu` for button `but` (1, 2 or 3) at the mouse, measuring each
    /// item with `width` in a font `font_height` tall, inside `screen`.
    pub fn start(
        but: u32,
        menu: &mut Menu,
        width: impl Fn(&str) -> i32,
        font_height: i32,
        m: &MouseEvent,
        screen: Rectangle,
    ) -> Self {
        let nitem = menu.items.len();
        let maxwid = menu.items.iter().map(|s| width(s)).max().unwrap_or(0);
        if menu.lasthit >= nitem {
            menu.lasthit = 0;
        }
        let line = font_height + VSPACING;
        let screenitem = ((screen.dy() - 10) / line.max(1)).max(0) as usize;
        let (scrolling, nitemdrawn, wid, off) = if nitem > MAXUNSCROLL || nitem > screenitem {
            let drawn = NSCROLL.min(screenitem).min(nitem);
            let off = menu.lasthit.saturating_sub(drawn / 2).min(nitem - drawn);
            (true, drawn, maxwid + GAP + SCROLLWID, off)
        } else {
            (false, nitem, maxwid, 0)
        };
        let lasti = menu.lasthit.saturating_sub(off);
        let r = Rectangle::from_coords(0, 0, wid, nitemdrawn as i32 * line).inset(-MARGIN);
        let r = r.sub_pt(Point::new(wid / 2, lasti as i32 * line + font_height / 2)).add_pt(m.xy);
        let mut pt = Point::new(0, 0);
        if r.max.x > screen.max.x {
            pt.x = screen.max.x - r.max.x;
        }
        if r.max.y > screen.max.y {
            pt.y = screen.max.y - r.max.y;
        }
        if r.min.x < screen.min.x {
            pt.x = screen.min.x - r.min.x;
        }
        if r.min.y < screen.min.y {
            pt.y = screen.min.y - r.min.y;
        }
        let menur = r.add_pt(pt);
        let textr = Rectangle::from_coords(
            menur.max.x - MARGIN - maxwid,
            menur.min.y + MARGIN,
            menur.max.x - MARGIN,
            menur.min.y + MARGIN + nitemdrawn as i32 * line,
        );
        let scrollr = scrolling.then(|| {
            let mut s = menur.inset(BORDER);
            s.max.x = s.min.x + SCROLLWID;
            s
        });
        let layout = MenuLayout { menur, textr, scrollr, nitem, nitemdrawn, font_height };
        let lasti = (nitemdrawn > 0).then_some(lasti);
        Self { mask: 1 << (but.clamp(1, 3) - 1), layout, off, lasti }
    }

    /// `emoveto` target: the centre of the highlighted item.
    pub fn warp_point(&self) -> Option<Point> {
        let r = self.layout.item_rect(self.lasti?);
        Some(Point::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2))
    }

    /// The highlighted item as an index into [`Menu::items`].
    pub fn highlighted(&self) -> Option<usize> {
        self.lasti.map(|i| i + self.off)
    }

    /// Feed one mouse event; on release `menu.lasthit` records the choice.
    pub fn track(&mut self, menu: &mut Menu, m: &MouseEvent) -> MenuEvent {
        if m.buttons & self.mask == 0 {
            return match self.highlighted() {
                Some(hit) => {
                    menu.lasthit = hit;
                    MenuEvent::Chosen(hit)
                }
                None => MenuEvent::Cancelled,
            };
        }
        self.lasti = self.layout.sel(m.xy);
        if self.lasti.is_none()
            && let Some(scrollr) = self.layout.scrollr
            && scrollr.contains(m.xy)
        {
            let l = &self.layout;
            let noff = ((m.xy.y - scrollr.min.y) as usize * l.nitem) / scrollr.dy().max(1) as usize;
            self.off = noff.saturating_sub(l.nitemdrawn / 2).min(l.nitem - l.nitemdrawn);
        }
        MenuEvent::Tracking
    }

    /// The menu as `menupaint`, `paintitem` and `menuscrollpaint` draw it,
    /// with item text measured by `width`.
    pub fn paint(&self, menu: &Menu, width: impl Fn(&str) -> i32) -> Vec<MenuPaint> {
        let l = &self.layout;
        let mut ops = vec![
            MenuPaint::Fill { r: l.menur, rgb: MENU_BACK },
            MenuPaint::Border { r: l.menur, width: BLACKBORDER, rgb: MENU_BORD },
        ];
        for i in 0..l.nitemdrawn {
            let Some(item) = menu.items.get(i + self.off) else { break };
            let lit = self.lasti == Some(i);
            ops.push(MenuPaint::Fill {
                r: l.item_rect(i),
                rgb: if lit { MENU_HIGH } else { MENU_BACK },
            });
            ops.push(MenuPaint::Text {
                at: l.text_origin(i, width(item)),
                text: item.clone(),
                rgb: if lit { MENU_HTEXT } else { MENU_TEXT },
            });
        }
        if let Some(scrollr) = l.scrollr {
            let mut r = scrollr;
            r.min.y = scrollr.min.y + (scrollr.dy() * self.off as i32) / l.nitem as i32;
            r.max.y =
                scrollr.min.y + (scrollr.dy() * (self.off + l.nitemdrawn) as i32) / l.nitem as i32;
            if r.max.y < r.min.y + 2 {
                r.max.y = r.min.y + 2;
            }
            ops.push(MenuPaint::Fill { r: scrollr, rgb: MENU_BACK });
            ops.push(MenuPaint::Border { r, width: 1, rgb: MENU_BORD });
            ops.push(MenuPaint::Fill { r: r.inset(1), rgb: MENU_HIGH });
        }
        ops
    }
}
