//! The system clipboard on iPhone.
//!
//! Slint's text fields don't bring up the iOS Paste menu, so the phone
//! window has Paste buttons. They read here. Copy from a chat line still
//! goes through Slint, whose iOS backend writes the same pasteboard
//! (`UIPasteboard.generalPasteboard`). Writing here is for a button that
//! copies without a text field, such as the recovery words.
//!
//! On any other system this does nothing: that window has its own clipboard.

#[cfg(target_os = "ios")]
use std::ffi::{CStr, CString};

/// The text on the clipboard, if there is any.
pub fn get() -> Option<String> {
    #[cfg(target_os = "ios")]
    unsafe {
        let ptr = swarm_pasteboard_get();
        if ptr.is_null() {
            return None;
        }
        let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        libc::free(ptr.cast());
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
    #[cfg(not(target_os = "ios"))]
    None
}

/// Puts `text` on the clipboard. False when this system doesn't use it.
pub fn set(text: &str) -> bool {
    #[cfg(target_os = "ios")]
    {
        let Ok(text) = CString::new(text) else {
            return false;
        };
        unsafe { swarm_pasteboard_set(text.as_ptr()) };
        true
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = text;
        false
    }
}

#[cfg(target_os = "ios")]
extern "C" {
    fn swarm_pasteboard_get() -> *mut std::ffi::c_char;
    fn swarm_pasteboard_set(text: *const std::ffi::c_char);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_clipboard_is_only_wired_on_ios() {
        if cfg!(target_os = "ios") {
            return;
        }
        assert!(get().is_none());
        assert!(!set("swarm-device:example"));
    }
}
