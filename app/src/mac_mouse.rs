//! Which CGEvent a remote mouse action posts on macOS (see
//! `remote_macos`). Kept here so a sustained drag can be tested on
//! every platform: a move while a button is held is a dragged event,
//! and the button stays down until it is let go.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

/// `CGEventType` values posted for the mouse.
pub const LEFT_DOWN: u32 = 1;
pub const LEFT_UP: u32 = 2;
pub const RIGHT_DOWN: u32 = 3;
pub const RIGHT_UP: u32 = 4;
pub const MOVED: u32 = 5;
pub const LEFT_DRAGGED: u32 = 6;
pub const RIGHT_DRAGGED: u32 = 7;
pub const OTHER_DOWN: u32 = 25;
pub const OTHER_UP: u32 = 26;
pub const OTHER_DRAGGED: u32 = 27;

/// `CGMouseButton`: left 0, right 1, centre 2.
const CG_LEFT: u32 = 0;
const CG_RIGHT: u32 = 1;
const CG_CENTRE: u32 = 2;

/// What one post carries: the event type, the `CGMouseButton`, and the
/// click count (0 for a plain move).
pub type Post = (u32, u32, i64);

/// The event for a pointer (`dragging`: a button is held; `button` is
/// then that button, 0 left, 1 middle, 2 right, or -1 if none) or for a
/// button (`dragging` false; `down` pressed or let go).
pub fn post(button: i32, down: bool, dragging: bool) -> Post {
    let which = cg_button(button);
    if dragging {
        let kind = match button {
            2 => RIGHT_DRAGGED,
            1 => OTHER_DRAGGED,
            _ => LEFT_DRAGGED,
        };
        return (kind, which, 1);
    }
    match button {
        2 => (if down { RIGHT_DOWN } else { RIGHT_UP }, CG_RIGHT, 1),
        1 => (if down { OTHER_DOWN } else { OTHER_UP }, CG_CENTRE, 1),
        0 => (if down { LEFT_DOWN } else { LEFT_UP }, CG_LEFT, 1),
        _ => (MOVED, CG_LEFT, 0),
    }
}

fn cg_button(button: i32) -> u32 {
    match button {
        2 => CG_RIGHT,
        1 => CG_CENTRE,
        _ => CG_LEFT,
    }
}

/// Buttons held on the Mac being controlled, so each pointer move
/// while one is down is posted as a drag of that button.
#[derive(Default)]
pub struct Held {
    buttons: Vec<u8>,
}

impl Held {
    pub fn pointer(&self) -> Post {
        let dragging = !self.buttons.is_empty();
        let button = self.buttons.last().copied().map(i32::from).unwrap_or(-1);
        post(button, false, dragging)
    }

    pub fn button(&mut self, button: u8, down: bool) -> Post {
        if down {
            if !self.buttons.contains(&button) {
                self.buttons.push(button);
            }
        } else {
            self.buttons.retain(|held| *held != button);
        }
        post(i32::from(button), down, false)
    }

    pub fn dragging(&self) -> bool {
        !self.buttons.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_with_no_button_held_is_a_plain_move() {
        assert_eq!(post(-1, false, false), (MOVED, CG_LEFT, 0));
        assert_eq!(Held::default().pointer(), (MOVED, CG_LEFT, 0));
    }

    #[test]
    fn a_left_press_and_release_are_down_and_up() {
        assert_eq!(post(0, true, false), (LEFT_DOWN, CG_LEFT, 1));
        assert_eq!(post(0, false, false), (LEFT_UP, CG_LEFT, 1));
    }

    /// Holding the trackpad and moving: every pointer while the button
    /// is still down is LeftMouseDragged, never MouseMoved and never
    /// LeftMouseUp. That is what keeps a window drag going on the Mac
    /// being controlled.
    #[test]
    fn a_sustained_left_drag_posts_dragged_until_the_button_is_let_go() {
        let mut held = Held::default();
        assert_eq!(held.button(0, true), (LEFT_DOWN, CG_LEFT, 1));
        assert!(held.dragging());
        for _ in 0..40 {
            assert_eq!(held.pointer(), (LEFT_DRAGGED, CG_LEFT, 1), "a move during the drag released or stopped dragging");
            assert!(held.dragging());
        }
        assert_eq!(held.button(0, false), (LEFT_UP, CG_LEFT, 1));
        assert!(!held.dragging());
        assert_eq!(held.pointer(), (MOVED, CG_LEFT, 0));
    }

    #[test]
    fn a_sustained_right_or_middle_drag_posts_that_button_dragged() {
        let mut held = Held::default();
        assert_eq!(held.button(2, true), (RIGHT_DOWN, CG_RIGHT, 1));
        for _ in 0..8 {
            assert_eq!(held.pointer(), (RIGHT_DRAGGED, CG_RIGHT, 1));
        }
        assert_eq!(held.button(2, false), (RIGHT_UP, CG_RIGHT, 1));

        assert_eq!(held.button(1, true), (OTHER_DOWN, CG_CENTRE, 1));
        for _ in 0..8 {
            assert_eq!(held.pointer(), (OTHER_DRAGGED, CG_CENTRE, 1));
        }
        assert_eq!(held.button(1, false), (OTHER_UP, CG_CENTRE, 1));
    }

    #[test]
    fn letting_one_of_two_held_buttons_go_keeps_dragging_the_other() {
        let mut held = Held::default();
        held.button(0, true);
        held.button(2, true);
        assert_eq!(held.pointer(), (RIGHT_DRAGGED, CG_RIGHT, 1));
        held.button(2, false);
        assert_eq!(held.pointer(), (LEFT_DRAGGED, CG_LEFT, 1));
        held.button(0, false);
        assert!(!held.dragging());
    }
}
