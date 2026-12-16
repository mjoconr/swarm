//! ScreenCaptureKit delivers the primary display and cursor. The native
//! side keeps only the newest pixel buffer until this thread reads it.

use super::{Grabber, ScreenInfo, MAX_FPS};
use anyhow::{anyhow, bail, Result};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::NonNull;
use swarm_core::video::{Picture, Shape};

extern "C" {
    fn swarm_macos_screen_open(
        width: *mut u32, height: *mut u32, fps: u32, display_index: c_int, error: *mut c_char, error_size: usize,
    ) -> *mut c_void;
    fn swarm_macos_screen_read(
        screen: *mut c_void, rgb: *mut u8, rgb_size: usize, wait: bool, error: *mut c_char, error_size: usize,
    ) -> c_int;
    fn swarm_macos_screen_close(screen: *mut c_void);
    fn swarm_macos_displays(
        x: *mut i32, y: *mut i32, w: *mut i32, h: *mut i32, pw: *mut i32, ph: *mut i32, primary: *mut i32, cap: c_int,
    ) -> c_int;
}

pub(super) struct MacScreen {
    handle: NonNull<c_void>,
    width: u32,
    height: u32,
    index: c_int,
    ended: Option<String>,
    rgb: Vec<u8>,
}

fn display_index() -> c_int {
    match crate::screens::summary().1 {
        0 => 1,
        n => n as c_int,
    }
}

pub(super) fn monitors() -> Vec<crate::screens::Monitor> {
    let mut x = [0i32; 8];
    let mut y = [0i32; 8];
    let mut w = [0i32; 8];
    let mut h = [0i32; 8];
    let mut pw = [0i32; 8];
    let mut ph = [0i32; 8];
    let mut primary = [0i32; 8];
    let n = unsafe { swarm_macos_displays(x.as_mut_ptr(), y.as_mut_ptr(), w.as_mut_ptr(), h.as_mut_ptr(), pw.as_mut_ptr(), ph.as_mut_ptr(), primary.as_mut_ptr(), 8) };
    let mut out = Vec::new();
    for i in 0..n as usize {
        if w[i] <= 0 || h[i] <= 0 || pw[i] <= 0 || ph[i] <= 0 {
            continue;
        }
        out.push(crate::screens::Monitor {
            primary: primary[i] != 0,
            pixels: crate::screens::Rect { x: 0, y: 0, width: pw[i] as u32, height: ph[i] as u32 },
            input: crate::screens::Rect { x: x[i], y: y[i], width: w[i] as u32, height: h[i] as u32 },
        });
    }
    out
}

impl MacScreen {
    pub(super) fn open() -> Result<Self> {
        let _ = super::follow_screens();
        if crate::screens::summary().1 == 0 {
            crate::screens::choose(1);
        }
        Self::open_index(display_index())
    }

    fn open_index(index: c_int) -> Result<Self> {
        let mut error = [0; 512];
        let mut width = Shape::LARGEST.width as u32;
        let mut height = Shape::LARGEST.height as u32;
        // The native call treats width and height as limits on input and
        // replaces them with the dimensions of the selected display.
        // Screen Recording already allowed: the main display, or the one
        // asked for. No system picker.
        let handle = unsafe {
            swarm_macos_screen_open(&mut width, &mut height, MAX_FPS, index, error.as_mut_ptr(), error.len())
        };
        let handle = NonNull::new(handle).ok_or_else(|| anyhow!(message(&error)))?;
        Ok(Self { handle, width, height, index, ended: None, rgb: Vec::new() })
    }

    fn into_parts(self) -> (NonNull<c_void>, u32, u32, c_int) {
        let parts = (self.handle, self.width, self.height, self.index);
        std::mem::forget(self);
        parts
    }

    /// The screen they asked for, or the main one if that one was unplugged.
    fn reopen(&mut self, index: c_int) -> Result<()> {
        let fresh = Self::open_index(index)?;
        let (handle, width, height, index) = fresh.into_parts();
        unsafe { swarm_macos_screen_close(self.handle.as_ptr()) };
        self.handle = handle;
        self.width = width;
        self.height = height;
        self.index = index;
        self.rgb.clear();
        self.ended = None;
        Ok(())
    }

    fn read(&mut self, wait: bool) -> Result<Option<Picture>> {
        let (width, height) = (self.width as usize, self.height as usize);
        let len = width * height * 3;
        self.rgb.reserve_exact(len);
        let mut error = [0; 512];
        // Native code writes len bytes only when a correctly sized frame
        // is available. No part of the allocation is read otherwise.
        let status = unsafe {
            swarm_macos_screen_read(self.handle.as_ptr(), self.rgb.as_mut_ptr(), len, wait, error.as_mut_ptr(), error.len())
        };
        match status {
            1 => {
                let mut rgb = std::mem::take(&mut self.rgb);
                unsafe { rgb.set_len(len) };
                Ok(Some(Picture::rgb(width, height, rgb)))
            }
            0 => Ok(None),
            -1 => {
                let why = message(&error);
                self.ended = Some(why.clone());
                Err(anyhow!(why))
            }
            _ => bail!("{}", message(&error)),
        }
    }
}

impl Grabber for MacScreen {
    fn info(&self) -> ScreenInfo {
        let (width, height) = (self.width, self.height);
        ScreenInfo { name: format!("screen {width}×{height}"), width, height }
    }

    fn grab(&mut self) -> Result<Picture> {
        self.read(true)?.ok_or_else(|| anyhow!("macOS did not return a screen picture"))
    }

    fn next(&mut self) -> Result<Option<Picture>> {
        // One display at a time. All falls back to the main display.
        if crate::screens::summary().1 == 0 {
            crate::screens::choose(1);
        }
        let want = display_index();
        if want != self.index {
            if self.reopen(want).is_err() {
                crate::screens::choose(1);
                if self.index != 1 {
                    self.reopen(1)?;
                }
            }
        }
        self.read(false)
    }

    fn ended(&self) -> Option<String> {
        self.ended.clone()
    }
}

impl Drop for MacScreen {
    fn drop(&mut self) {
        unsafe { swarm_macos_screen_close(self.handle.as_ptr()) };
    }
}

fn message(buffer: &[c_char]) -> String {
    // The buffer starts zeroed and the shim writes only NUL-terminated
    // strings to it.
    let text = unsafe { CStr::from_ptr(buffer.as_ptr()) };
    if text.is_empty() {
        "macOS screen capture failed".into()
    } else {
        text.to_string_lossy().into_owned()
    }
}
