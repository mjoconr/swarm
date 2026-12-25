//! Screen capture on iPhone, through ReplayKit.
//!
//! Full-screen sharing uses a Broadcast Upload Extension: iOS asks the
//! person to tap Start Broadcast, then the extension writes pictures
//! into an App Group file this process reads. If that extension or App
//! Group is missing (a personal-team install, say), ReplayKit captures
//! Swarm's own screen while the app is open. Pictures are already RGB,
//! upright, and no larger than 1280 on the long side.

use super::{Grabber, ScreenInfo, MAX_FPS};
use anyhow::{anyhow, bail, Result};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::NonNull;
use swarm_core::video::Picture;

extern "C" {
    fn swarm_ios_screen_open(quiet: c_int, fps: u32, width: *mut u32, height: *mut u32, error: *mut c_char, error_size: usize) -> *mut c_void;
    fn swarm_ios_screen_read(screen: *mut c_void, rgb: *mut u8, rgb_size: usize, wait: bool, width: *mut u32, height: *mut u32, error: *mut c_char, error_size: usize) -> c_int;
    fn swarm_ios_screen_close(screen: *mut c_void);
    fn swarm_ios_screen_ended(screen: *mut c_void, error: *mut c_char, error_size: usize) -> c_int;
}

pub(super) struct IosScreen {
    handle: NonNull<c_void>,
    width: u32,
    height: u32,
    ended: Option<String>,
    rgb: Vec<u8>,
}

fn message(buffer: &[c_char]) -> String {
    let text = unsafe { CStr::from_ptr(buffer.as_ptr()) };
    if text.is_empty() {
        "This iPhone could not share its screen. Try again.".into()
    } else {
        text.to_string_lossy().into_owned()
    }
}

impl IosScreen {
    pub(super) fn open() -> Result<Self> {
        Self::open_inner(false)
    }

    pub(super) fn open_without_prompt() -> Result<Self> {
        Self::open_inner(true)
    }

    fn open_inner(quiet: bool) -> Result<Self> {
        let mut error = [0; 512];
        let mut width = 0u32;
        let mut height = 0u32;
        let handle = unsafe { swarm_ios_screen_open(quiet as c_int, MAX_FPS, &mut width, &mut height, error.as_mut_ptr(), error.len()) };
        let handle = NonNull::new(handle).ok_or_else(|| anyhow!(message(&error)))?;
        if width == 0 || height == 0 {
            unsafe { swarm_ios_screen_close(handle.as_ptr()) };
            bail!("This iPhone did not show a screen picture. Try again.");
        }
        Ok(Self { handle, width, height, ended: None, rgb: Vec::new() })
    }

    fn read(&mut self, wait: bool) -> Result<Option<Picture>> {
        let mut error = [0; 512];
        let mut width = self.width;
        let mut height = self.height;
        let cap = (1280 * 1280 * 3) as usize;
        self.rgb.resize(cap, 0);
        let status = unsafe {
            swarm_ios_screen_read(
                self.handle.as_ptr(),
                self.rgb.as_mut_ptr(),
                self.rgb.len(),
                wait,
                &mut width,
                &mut height,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        match status {
            1 => {
                if width == 0 || height == 0 || (width as usize).saturating_mul(height as usize).saturating_mul(3) > self.rgb.len() {
                    bail!("This iPhone sent a screen picture Swarm could not read.");
                }
                self.width = width;
                self.height = height;
                let len = width as usize * height as usize * 3;
                Ok(Some(Picture::rgb(width as usize, height as usize, self.rgb[..len].to_vec())))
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

impl Grabber for IosScreen {
    fn info(&self) -> ScreenInfo {
        ScreenInfo { name: format!("screen {}×{}", self.width, self.height), width: self.width, height: self.height }
    }

    fn grab(&mut self) -> Result<Picture> {
        self.read(true)?.ok_or_else(|| anyhow!("This iPhone did not show a screen picture. Try again."))
    }

    fn next(&mut self) -> Result<Option<Picture>> {
        match self.read(false) {
            Ok(picture) => Ok(picture),
            Err(e) => {
                if self.ended.is_none() {
                    let mut error = [0; 512];
                    let ended = unsafe { swarm_ios_screen_ended(self.handle.as_ptr(), error.as_mut_ptr(), error.len()) };
                    if ended != 0 {
                        self.ended = Some(message(&error));
                    }
                }
                Err(e)
            }
        }
    }

    fn ended(&self) -> Option<String> {
        if let Some(why) = &self.ended {
            return Some(why.clone());
        }
        let mut error = [0; 512];
        let ended = unsafe { swarm_ios_screen_ended(self.handle.as_ptr(), error.as_mut_ptr(), error.len()) };
        (ended != 0).then(|| message(&error))
    }
}

impl Drop for IosScreen {
    fn drop(&mut self) {
        unsafe { swarm_ios_screen_close(self.handle.as_ptr()) };
    }
}
