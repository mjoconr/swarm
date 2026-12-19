//! Cameras on iPhone, through AVFoundation.
//!
//! The same capture session as macOS (`camera_macos`), with the iOS
//! permission question and the phone's two cameras. The back one reads a
//! QR code. A call uses the front one unless Settings chose another.
//! Pictures are turned upright for how the phone is held, by the capture
//! connection (`videoRotationAngle` on iOS 17, `videoOrientation` before
//! that), and scaled to 720p by the camera. Front and back cameras do
//! not share a landscape angle. The window mirrors a front camera;
//! these frames are not. iOS pauses capture in the background; the
//! worker waits rather than treating that as the camera stopping.
//!
//! While a code is being scanned, `AVCaptureMetadataOutput` reads it.
//! The strings land in `HardwareCodes` and the software reader is not
//! run. `SWARM_CAMERA=test` still shows a test pattern, and never opens this.

use super::{ios_refused, CameraInfo, Captured, Found, Frame, HardwareCodes, Size, WANT_FPS};
use anyhow::{anyhow, bail, Result};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use swarm_core::video::Recycled;
use tokio::sync::watch;

type DeviceCallback = extern "C" fn(*mut c_void, *const c_char, *const c_char);
type FrameCallback = extern "C" fn(*mut c_void, *const u8, usize, usize, usize);
type CodeCallback = extern "C" fn(*mut c_void, *const c_char);

extern "C" {
    fn swarm_camera_devices(emit: DeviceCallback, context: *mut c_void);
    fn swarm_camera_authorize() -> c_int;
    fn swarm_camera_open(
        id: *const c_char,
        width: u32,
        height: u32,
        fps: u32,
        scan: c_int,
        error: *mut *mut c_char,
    ) -> *mut c_void;
    fn swarm_camera_reads_codes(handle: *mut c_void) -> c_int;
    fn swarm_camera_codes(handle: *mut c_void, emit: CodeCallback, context: *mut c_void);
    fn swarm_camera_take(
        handle: *mut c_void,
        millis: u32,
        emit: FrameCallback,
        context: *mut c_void,
    ) -> c_int;
    fn swarm_camera_close(handle: *mut c_void);
    fn swarm_camera_paused(handle: *mut c_void) -> c_int;
}

/// C callback for the Objective-C capture path's fallback table.
#[no_mangle]
pub extern "C" fn swarm_ios_capture_angle(interface: c_int, front: c_int, native: u32) -> u32 {
    super::ios_capture_angle(interface, front != 0, native)
}

/// Name and how to open it, as `camera::look_for_cameras` wants. Front
/// cameras first, then the back.
pub fn cameras() -> Vec<(String, String)> {
    extern "C" fn found(context: *mut c_void, name: *const c_char, id: *const c_char) {
        if name.is_null() || id.is_null() {
            return;
        }
        unsafe {
            let list = &mut *context.cast::<Vec<(String, String)>>();
            let name = CStr::from_ptr(name).to_string_lossy().into_owned();
            let id = CStr::from_ptr(id).to_string_lossy().into_owned();
            list.push((name, id));
        }
    }
    let mut list = Vec::new();
    unsafe { swarm_camera_devices(found, (&mut list as *mut Vec<_>).cast()) };
    list
}

fn candidates(choice: Option<&str>) -> Result<Vec<Found>> {
    let mut cameras = super::found();
    if cameras.is_empty() {
        bail!("this iPhone doesn't have a camera Swarm can use");
    }
    let Some(choice) = choice else {
        return Ok(cameras);
    };
    let matching = cameras
        .iter()
        .position(|camera| camera.open == choice || camera.name == choice)
        .or_else(|| choice.parse::<usize>().ok().filter(|&i| i < cameras.len()))
        .or_else(|| {
            let choice = choice.to_lowercase();
            cameras
                .iter()
                .position(|camera| camera.name.to_lowercase().contains(&choice))
        });
    match matching {
        Some(i) => Ok(vec![cameras.swap_remove(i)]),
        None => bail!("there's no camera called {choice}"),
    }
}

/// No bigger than 720p. The camera scales to that in hardware. 1080p and
/// 4K, copied a pixel at a time into the window, came through too slowly
/// to follow the phone, for a code and for a call.
fn phone_size((width, height): Size) -> Size {
    let width = width.max(1);
    let cap = 1280.min(width);
    let height = ((height as u64 * cap as u64) / width as u64).max(1) as u32;
    (cap, height)
}

struct NativeCamera {
    handle: NonNull<c_void>,
    /// Apple's QR detector is on this session.
    reads_codes: bool,
}

struct FrameSlot<'a> {
    memory: &'a mut Recycled,
    picture: Option<Frame>,
}

extern "C" fn receive_frame(
    context: *mut c_void,
    pixels: *const u8,
    width: usize,
    height: usize,
    stride: usize,
) {
    if pixels.is_null() || width == 0 || height == 0 || width > 4096 || height > 4096 {
        return;
    }
    let Some(row_bytes) = width.checked_mul(3) else {
        return;
    };
    let Some(len) = stride
        .checked_mul(height.saturating_sub(1))
        .and_then(|n| n.checked_add(row_bytes))
    else {
        return;
    };
    if len > isize::MAX as usize {
        return;
    }
    let (slot, bytes) = unsafe {
        (
            &mut *context.cast::<FrameSlot<'_>>(),
            std::slice::from_raw_parts(pixels, len),
        )
    };
    // Already RGB, from Accelerate. Copy the rows; don't swap channels.
    let mut rgb = slot.memory.bytes();
    if !super::copy_rgb(bytes, width, height, stride, &mut rgb) {
        return;
    }
    slot.picture = Some(Frame::rgb(width, height, rgb));
}

impl NativeCamera {
    fn open(id: &str, (width, height): Size, scan: bool) -> Result<Self> {
        let id = CString::new(id)?;
        let mut error = std::ptr::null_mut();
        let camera = unsafe {
            swarm_camera_open(
                id.as_ptr(),
                width,
                height,
                WANT_FPS,
                scan as c_int,
                &mut error,
            )
        };
        if let Some(camera) = NonNull::new(camera) {
            let reads_codes = unsafe { swarm_camera_reads_codes(camera.as_ptr()) } != 0;
            return Ok(Self {
                handle: camera,
                reads_codes,
            });
        }
        if error.is_null() {
            bail!("The camera didn't start. Try again.");
        }
        let reason = unsafe {
            let reason = CStr::from_ptr(error).to_string_lossy().into_owned();
            libc::free(error.cast());
            reason
        };
        Err(anyhow!(reason))
    }

    fn take(&self, memory: &mut Recycled) -> Result<Option<Frame>> {
        let mut slot = FrameSlot {
            memory,
            picture: None,
        };
        let status = unsafe {
            swarm_camera_take(
                self.handle.as_ptr(),
                100,
                receive_frame,
                (&mut slot as *mut FrameSlot<'_>).cast(),
            )
        };
        if status < 0 {
            bail!("The camera stopped. Try again.");
        }
        Ok(slot.picture)
    }

    fn paused(&self) -> bool {
        unsafe { swarm_camera_paused(self.handle.as_ptr()) != 0 }
    }

    /// QR strings Apple has read since the last look. Empty when the
    /// detector is on and nothing is in frame.
    fn codes(&self) -> Vec<String> {
        if !self.reads_codes {
            return Vec::new();
        }
        extern "C" fn emit(context: *mut c_void, text: *const c_char) {
            if text.is_null() {
                return;
            }
            let text = unsafe { CStr::from_ptr(text) };
            let Ok(text) = text.to_str() else { return };
            if text.len() > 16 * 1024 {
                return;
            }
            unsafe { &mut *context.cast::<Vec<String>>() }.push(text.to_string());
        }
        let mut found = Vec::new();
        unsafe {
            swarm_camera_codes(
                self.handle.as_ptr(),
                emit,
                (&mut found as *mut Vec<String>).cast(),
            )
        };
        found
    }
}

impl Drop for NativeCamera {
    fn drop(&mut self) {
        unsafe { swarm_camera_close(self.handle.as_ptr()) };
    }
}

fn first_picture(camera: &NativeCamera, memory: &mut Recycled) -> Result<Frame> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(frame) = camera.take(memory)? {
            return Ok(frame);
        }
    }
    bail!("The camera didn't show a picture. Try again.")
}

fn open(
    choice: Option<String>,
    want: Size,
    memory: &mut Recycled,
    scan: bool,
) -> Result<(NativeCamera, CameraInfo, Frame)> {
    let cameras = candidates(choice.as_deref())?;
    let allowed = unsafe { swarm_camera_authorize() };
    if allowed != 1 {
        bail!(ios_refused(allowed));
    }
    let want = phone_size(want);
    let mut tried = Vec::new();
    for Found { name, open } in cameras {
        match NativeCamera::open(&open, want, scan).and_then(|camera| {
            let frame = first_picture(&camera, memory)?;
            Ok((camera, frame))
        }) {
            Ok((camera, frame)) => {
                let (width, height) = (frame.width as u32, frame.height as u32);
                let info = CameraInfo {
                    device: open,
                    name: name.clone(),
                    width,
                    height,
                    format: "BGRA".into(),
                    faces_away: name.starts_with("back camera"),
                };
                return Ok((camera, info, frame));
            }
            Err(error) => tried.push(format!("{name}: {error:#}")),
        }
    }
    bail!("The camera didn't start ({})", tried.join("; "))
}

fn note_codes(camera: &NativeCamera, codes: &Option<Arc<HardwareCodes>>) {
    let Some(codes) = codes else { return };
    if camera.reads_codes {
        codes.set(camera.codes());
    }
}

pub(super) fn start(
    choice: Option<String>,
    want: Size,
    latest: watch::Sender<Option<Arc<Frame>>>,
    captured: Arc<Captured>,
    stop: Arc<AtomicBool>,
    codes: Option<Arc<HardwareCodes>>,
) -> Result<(CameraInfo, bool, JoinHandle<()>)> {
    let (ready, opened) = mpsc::sync_channel(1);
    let scan = codes.is_some();
    let thread = thread::spawn(move || {
        let mut memory = Recycled::default();
        let (camera, info, first) = match open(choice, want, &mut memory, scan) {
            Ok(started) => started,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let reads = camera.reads_codes;
        latest.send_replace(Some(memory.share(first)));
        captured.add();
        if ready.send(Ok((info, reads))).is_err() {
            return;
        }
        let mut last = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            note_codes(&camera, &codes);
            match camera.take(&mut memory) {
                Ok(Some(frame)) => {
                    note_codes(&camera, &codes);
                    latest.send_replace(Some(memory.share(frame)));
                    captured.add();
                    last = Instant::now();
                }
                // iOS pauses the camera in the background. That is not
                // a stall: keep the call, and take pictures again when
                // Swarm is in front.
                Ok(None) if camera.paused() || last.elapsed() < Duration::from_secs(5) => {}
                _ => break,
            }
        }
    });
    match opened.recv() {
        Ok(Ok((info, reads))) => Ok((info, reads, thread)),
        result => {
            let _ = thread.join();
            Err(result
                .ok()
                .and_then(Result::err)
                .unwrap_or_else(|| anyhow!("The camera stopped. Try again.")))
        }
    }
}
