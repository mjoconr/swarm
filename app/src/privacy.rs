//! macOS Screen Recording and Accessibility. Both are asked once, in
//! System Settings, and remembered for this app's signature. Asking
//! (`CGRequestScreenCaptureAccess`, and `AXIsProcessTrustedWithOptions`
//! with the prompt option) is what puts Swarm on those lists. A later
//! update signed by the same team keeps the ticks. A copy installed by
//! hand may have to be ticked again.

/// Said when a call tries to share the screen on a Mac that hasn't
/// allowed it yet. No system picker is shown with it (see
/// `screen::open_without_prompt`).
pub const SCREEN_DENIED: &str = "macOS hasn't allowed Swarm to record the screen. In Settings, open Screen Recording and turn Swarm on, then try again";

/// Said when control is asked for and Accessibility isn't allowed yet.
pub const CONTROL_DENIED: &str = "macOS hasn't allowed Swarm to control this computer. In Settings, open Accessibility and turn Swarm on, then try again";

/// What the person trying to help is told, in place of a silent failure.
pub const CONTROL_DENIED_THEM: &str = "They need to turn on Accessibility for Swarm on their Mac";

/// What the person trying to see the screen is told.
pub const SCREEN_DENIED_THEM: &str = "They need to turn on Screen Recording for Swarm on their Mac";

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

/// How long a permission check is kept. The window redraws every 300 ms;
/// asking macOS each time is a TCC call on every redraw. A change made
/// in System Settings shows within this.
const ACCESS_KEPT: std::time::Duration = std::time::Duration::from_secs(2);

static ACCESS: std::sync::Mutex<Option<(std::time::Instant, Access)>> = std::sync::Mutex::new(None);

/// Ask again on the next `access`, after System Settings was opened or
/// a permission was requested.
pub fn forget_access() {
    *ACCESS.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
    let mut kept = ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, access)) = *kept {
        if at.elapsed() < ACCESS_KEPT {
            return access;
        }
    }
    let access = read_access();
    *kept = Some((std::time::Instant::now(), access));
    access
}

fn read_access() -> Access {
    #[cfg(target_os = "macos")]
    {
        Access { applies: true, screen: screen_recording(), control: accessibility() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Access { applies: false, screen: true, control: true }
    }
}

/// Asks macOS for Screen Recording if it isn't allowed yet, so Swarm
/// appears in that list. Already allowed: nothing is shown.
pub fn request_screen_recording() -> bool {
    forget_access();
    #[cfg(target_os = "macos")]
    {
        unsafe { swarm_macos_request_screen_recording() == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Asks macOS for Accessibility if it isn't allowed yet. The prompt is
/// what registers Swarm under Privacy & Security > Accessibility.
pub fn request_accessibility() -> bool {
    forget_access();
    #[cfg(target_os = "macos")]
    {
        unsafe { swarm_macos_request_accessibility() == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Before a tick or an Allow that shares the screen (`control`: and the
/// mouse). Asks only for what isn't granted yet.
pub fn prepare(control: bool) {
    if !screen_recording() {
        let _ = request_screen_recording();
    }
    if control && !accessibility() {
        let _ = request_accessibility();
    }
}

/// The plain sentence for the other person, when `why` is a Mac
/// permission. `None` for anything else.
pub fn told_to_them(why: &str) -> Option<&'static str> {
    if why.contains(CONTROL_DENIED) || (why.contains("Accessibility") && why.contains("Swarm")) {
        Some(CONTROL_DENIED_THEM)
    } else if why.contains(SCREEN_DENIED) || (why.contains("Screen Recording") && why.contains("Swarm")) {
        Some(SCREEN_DENIED_THEM)
    } else {
        None
    }
}

/// Which settings pane would fix `text`, if it's one of those refusals.
pub fn fix_for(text: &str) -> Option<Pane> {
    if told_to_them(text) == Some(CONTROL_DENIED_THEM) || text.contains(CONTROL_DENIED) {
        Some(Pane::Accessibility)
    } else if told_to_them(text) == Some(SCREEN_DENIED_THEM) || text.contains(SCREEN_DENIED) {
        Some(Pane::Screen)
    } else {
        None
    }
}

/// Opens System Settings on `pane`.
pub fn open(pane: Pane) {
    forget_access();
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
    fn swarm_macos_request_screen_recording() -> i32;
    fn swarm_macos_accessibility_trusted() -> i32;
    fn swarm_macos_request_accessibility() -> i32;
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

    #[test]
    fn a_mac_that_hasnt_allowed_accessibility_is_told_to_both_sides() {
        assert_eq!(told_to_them(CONTROL_DENIED), Some(CONTROL_DENIED_THEM));
        assert_eq!(told_to_them(SCREEN_DENIED), Some(SCREEN_DENIED_THEM));
        assert_eq!(fix_for(CONTROL_DENIED), Some(Pane::Accessibility));
        assert_eq!(fix_for(&format!("couldn't share: {SCREEN_DENIED}")), Some(Pane::Screen));
        assert_eq!(told_to_them("the screen isn't being shared"), None);
        assert!(CONTROL_DENIED_THEM.contains("Accessibility"));
    }
}
