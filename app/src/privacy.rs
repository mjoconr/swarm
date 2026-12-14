//! macOS Screen Recording and Accessibility. Both are asked once, in
//! System Settings, and remembered by macOS for this app. Swarm only
//! checks, and opens the right pane; it doesn't put up the system
//! prompt itself during a call, which would be something to click.

/// Said when a call tries to share the screen on a Mac that hasn't
/// allowed it yet. No system picker is shown with it (see
/// `screen::open_without_prompt`).
pub const SCREEN_DENIED: &str = "macOS hasn't allowed Swarm to record the screen. In Settings, open Screen Recording and turn Swarm on, then try again";

/// Said when control is asked for and Accessibility isn't allowed yet.
pub const CONTROL_DENIED: &str = "macOS hasn't allowed Swarm to control this computer. In Settings, open Accessibility and turn Swarm on, then try again";

/// Which System Settings pane to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Screen,
    Accessibility,
}

/// Whether this system has those two permissions to grant. A Mac does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub applies: bool,
    pub screen: bool,
    pub control: bool,
}

/// The deep link System Settings opens for `pane`.
pub fn pane_url(pane: Pane) -> &'static str {
    match pane {
        Pane::Screen => "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        Pane::Accessibility => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    }
}

/// Screen Recording is allowed. On anything but a Mac there's nothing
/// to grant, so this is true.
pub fn screen_recording() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { swarm_macos_screen_recording_allowed() == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Accessibility is allowed, so posted mouse and keys are taken.
pub fn accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { swarm_macos_accessibility_trusted() == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn access() -> Access {
    #[cfg(target_os = "macos")]
    {
        Access { applies: true, screen: screen_recording(), control: accessibility() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Access { applies: false, screen: true, control: true }
    }
}

/// Opens System Settings on `pane`.
pub fn open(pane: Pane) {
    #[cfg(target_os = "macos")]
    {
        let name = match pane {
            Pane::Screen => "Privacy_ScreenCapture\0",
            Pane::Accessibility => "Privacy_Accessibility\0",
        };
        unsafe { swarm_macos_open_privacy(name.as_ptr().cast()) }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pane;
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn swarm_macos_screen_recording_allowed() -> i32;
    fn swarm_macos_accessibility_trusted() -> i32;
    fn swarm_macos_open_privacy(pane: *const i8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_links_name_the_two_panes() {
        assert!(pane_url(Pane::Screen).contains("Privacy_ScreenCapture"));
        assert!(pane_url(Pane::Accessibility).contains("Privacy_Accessibility"));
        assert!(pane_url(Pane::Screen).starts_with("x-apple.systempreferences:"));
    }
}
