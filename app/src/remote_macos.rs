//! Being controlled on macOS (see `remote`): what's sent is done with
//! CGEvent on the main display, the one that's shared.
//!
//! Accessibility has to be allowed once, in System Settings. Without it
//! macOS drops what's posted, so control is refused and the message says
//! how to allow it. Your own mouse isn't told apart from what's posted
//! (as on Wayland), so it doesn't pause them; Take back control and End
//! still do.

use crate::remote::Injector;
use anyhow::{bail, Result};
use std::ffi::CString;
use swarm_core::remote::{BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};

pub struct MacInjector {
    buttons: Vec<u8>,
    point: (f64, f64),
}

impl MacInjector {
    pub fn open() -> Result<MacInjector> {
        if !crate::privacy::accessibility() {
            bail!("{}", crate::privacy::CONTROL_DENIED);
        }
        Ok(MacInjector { buttons: Vec::new(), point: (0.5, 0.5) })
    }
}

impl Injector for MacInjector {
    fn pointer(&mut self, x: f64, y: f64) -> Result<()> {
        self.point = (x, y);
        let dragging = !self.buttons.is_empty();
        let button = self.buttons.last().copied().map(mouse_button).unwrap_or(-1);
        let (ax, ay) = crate::screens::pointer(x, y);
        posted(unsafe { swarm_macos_post_mouse_at(ax as f64, ay as f64, button, 0, i32::from(dragging)) })
    }

    fn button(&mut self, button: u8, down: bool) -> Result<()> {
        if down {
            if !self.buttons.contains(&button) {
                self.buttons.push(button);
            }
        } else {
            self.buttons.retain(|held| *held != button);
        }
        let (x, y) = self.point;
        let (ax, ay) = crate::screens::pointer(x, y);
        posted(unsafe { swarm_macos_post_mouse_at(ax as f64, ay as f64, mouse_button(button), i32::from(down), 0) })
    }

    fn wheel(&mut self, dx: i32, dy: i32) -> Result<()> {
        posted(unsafe { swarm_macos_post_wheel(dx, dy) })
    }

    fn key(&mut self, key: char, down: bool) -> Result<()> {
        match crate::mac_keys::keycode(key) {
            Some(code) => posted(unsafe { swarm_macos_post_key(code, i32::from(down)) }),
            None if down => self.text(&key.to_string()),
            None => Ok(()),
        }
    }

    fn text(&mut self, text: &str) -> Result<()> {
        for ch in text.chars() {
            let encoded = CString::new(ch.to_string()).map_err(|_| anyhow::anyhow!("a character couldn't be sent"))?;
            posted(unsafe { swarm_macos_post_text(encoded.as_ptr()) })?;
        }
        Ok(())
    }
}

fn mouse_button(button: u8) -> i32 {
    match button {
        BUTTON_RIGHT => 2,
        BUTTON_MIDDLE => 1,
        BUTTON_LEFT => 0,
        _ => 0,
    }
}

fn posted(status: i32) -> Result<()> {
    if status == 0 { Ok(()) } else { bail!("macOS didn't take that") }
}

extern "C" {
    fn swarm_macos_post_mouse(x: f64, y: f64, button: i32, down: i32, dragging: i32) -> i32;
    fn swarm_macos_post_mouse_at(x: f64, y: f64, button: i32, down: i32, dragging: i32) -> i32;
    fn swarm_macos_post_wheel(dx: i32, dy: i32) -> i32;
    fn swarm_macos_post_key(keycode: u16, down: i32) -> i32;
    fn swarm_macos_post_text(utf8: *const i8) -> i32;
}
