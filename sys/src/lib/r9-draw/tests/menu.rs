//! `emenuhit` geometry, hit testing and button tracking.

use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::menu::{MENU_HIGH, MENU_HTEXT, Menu, MenuEvent, MenuHit, MenuPaint, NSCROLL};

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 640, 480);
const FH: i32 = 16;

fn width(s: &str) -> i32 {
    s.len() as i32 * 8
}

fn mouse(x: i32, y: i32, buttons: i32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, ..MouseEvent::default() }
}

fn open(menu: &mut Menu, x: i32, y: i32) -> MenuHit {
    MenuHit::start(3, menu, width, FH, &mouse(x, y, 4), SCREEN)
}

#[test]
fn the_last_hit_item_opens_under_the_mouse() {
    let mut menu = Menu::new(&["new", "check", "exit"]);
    let hit = open(&mut menu, 100, 100);
    assert_eq!(hit.layout.menur, Rectangle::from_coords(76, 88, 124, 150));
    assert_eq!(hit.layout.textr, Rectangle::from_coords(80, 92, 120, 146));
    assert_eq!(hit.layout.item_rect(0), Rectangle::from_coords(78, 90, 122, 112));
    assert_eq!(hit.highlighted(), Some(0));
    assert_eq!(hit.layout.sel(Point::new(100, 100)), Some(0));

    menu.lasthit = 2;
    let hit = open(&mut menu, 100, 100);
    assert_eq!(hit.highlighted(), Some(2));
    assert_eq!(hit.layout.sel(Point::new(100, 100)), Some(2));
    let warp = hit.warp_point().unwrap();
    assert_eq!(hit.layout.sel(warp), Some(2));
}

#[test]
fn release_over_an_item_chooses_it_and_outside_cancels() {
    let mut menu = Menu::new(&["new", "check", "exit"]);
    let mut hit = open(&mut menu, 100, 100);
    assert_eq!(hit.track(&mut menu, &mouse(100, 133, 4)), MenuEvent::Tracking);
    assert_eq!(hit.highlighted(), Some(2));
    assert_eq!(hit.track(&mut menu, &mouse(100, 133, 0)), MenuEvent::Chosen(2));
    assert_eq!(menu.lasthit, 2);

    let mut hit = open(&mut menu, 100, 100);
    assert_eq!(hit.track(&mut menu, &mouse(300, 300, 4)), MenuEvent::Tracking);
    assert_eq!(hit.highlighted(), None);
    assert_eq!(hit.track(&mut menu, &mouse(300, 300, 0)), MenuEvent::Cancelled);
    assert_eq!(menu.lasthit, 2);
}

#[test]
fn other_buttons_do_not_end_the_menu() {
    let mut menu = Menu::new(&["alpha", "beta"]);
    let mut hit = MenuHit::start(2, &mut menu, width, FH, &mouse(50, 50, 2), SCREEN);
    assert_eq!(hit.track(&mut menu, &mouse(50, 50, 2 | 4)), MenuEvent::Tracking);
    assert_eq!(hit.track(&mut menu, &mouse(50, 50, 4)), MenuEvent::Chosen(0));
}

#[test]
fn a_menu_near_the_edge_is_pushed_onto_the_screen() {
    let mut menu = Menu::new(&["restart", "exit"]);
    let hit = open(&mut menu, 2, 478);
    let r = hit.layout.menur;
    assert!(SCREEN.contains_rect(r), "{r:?}");
    assert_eq!(r.min.x, 0);
    assert_eq!(r.max.y, 480);
}

#[test]
fn long_menus_scroll() {
    let items: Vec<String> = (0..40).map(|i| format!("level {i}")).collect();
    let mut menu = Menu::new(&items);
    menu.lasthit = 30;
    let mut hit = open(&mut menu, 300, 240);
    assert_eq!(hit.layout.nitemdrawn, NSCROLL);
    assert_eq!(hit.off, 20);
    assert_eq!(hit.highlighted(), Some(30));
    let scrollr = hit.layout.scrollr.unwrap();
    hit.track(&mut menu, &mouse(scrollr.min.x + 2, scrollr.min.y + 1, 4));
    assert_eq!(hit.off, 0);
    let paint = hit.paint(&menu, width);
    assert!(paint.iter().any(|op| matches!(op, MenuPaint::Text { text, .. } if text == "level 0")));
}

#[test]
fn painting_highlights_only_the_selected_item() {
    let mut menu = Menu::new(&["new", "exit"]);
    let hit = open(&mut menu, 100, 100);
    let lit: Vec<_> = hit
        .paint(&menu, width)
        .into_iter()
        .filter(|op| {
            matches!(op, MenuPaint::Fill { rgb, .. } if *rgb == MENU_HIGH)
                || matches!(op, MenuPaint::Text { rgb, .. } if *rgb == MENU_HTEXT)
        })
        .collect();
    assert_eq!(lit.len(), 2);
    assert!(matches!(&lit[1], MenuPaint::Text { text, at, .. } if text == "new" && at.x == 88));
}
