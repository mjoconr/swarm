//! Cameras on iOS, not built yet.
//!
//! TODO(ios): AVFoundation (`AVCaptureSession`), modelled on
//! `camera_macos.rs`, plus the permission prompt. Phase 1 lists no
//! cameras. `SWARM_CAMERA=test` still shows a test pattern.

/// Name and how to open it, as `camera::look_for_cameras` wants. Empty
/// until AVFoundation is wired up.
pub fn cameras() -> Vec<(String, String)> {
    Vec::new()
}
