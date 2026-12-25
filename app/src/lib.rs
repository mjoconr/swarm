//! The shared app layer: everything a swarm app needs between the network
//! (`swarm_core`) and the screen. Front ends — the terminal UI in `cli/`,
//! the desktop and phone apps — draw what this works out, and pass on
//! what the person does; none of them decides what to show on its own,
//! so they all show the same thing.

/// When this build was made (local time, to the minute; see `build.rs`).
/// The Help tab, the manual and `swarm --version` show it with the version.
pub const BUILT: &str = env!("SWARM_BUILT");

/// Swarm's version, its build number, and when this build was made.
/// A tag build is that tag: "4.0.5 (152) (built YYYY-MM-DD HH:MM)".
/// Any other build is the Cargo package version. The number in brackets
/// is the Actions run number, or 0 for a local build. The updater compares
/// `update::FULL_VERSION`, which is this version without the number or the date.
pub const VERSION: &str = concat!(env!("SWARM_VERSION"), " (", env!("SWARM_BUILD_NUMBER"), ") (built ", env!("SWARM_BUILT"), ")");

pub mod actions;
pub mod addrs;
pub mod audio;
pub mod autoanswer;
pub mod avatar;
pub mod calls;
pub mod camera;
pub mod chat;
pub mod clipboard;
pub mod colours;
pub mod contact;
pub mod commands;
pub mod control;
pub mod devices;
pub mod discovery;
pub mod filedialog;
pub mod hardware;
pub mod ipc;
pub mod jobs;
pub mod launch;
pub mod links;
pub mod login;
pub mod manual;
pub mod meter;
pub mod audio_devices;
pub mod mac_keys;
pub mod mac_mouse;
pub mod names;
pub mod notes;
pub mod notify;
pub mod paths;
pub mod peerbook;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
pub mod portal_helper;
pub mod prefs;
pub mod privacy;
pub mod progress;
pub mod prompts;
pub mod remote;
#[cfg(target_os = "macos")]
pub mod remote_macos;
#[cfg(target_os = "linux")]
pub mod remote_wayland;
#[cfg(target_os = "linux")]
pub mod remote_x11;
#[cfg(windows)]
pub mod remote_win;
pub mod ringtone;
pub mod screen;
pub mod screens;
pub mod secret;
pub mod sound;
pub mod sidebar;
pub mod text;
pub mod talking;
pub mod time;
pub mod update;

pub use swarm_media::{h264, h265, jpeg};
#[cfg(target_os = "linux")]
pub use swarm_media::{nv_sys, va_sys, video_nv, video_va};

pub use paths::{data_dir, dirs_home, expand_home, paths, unix_now};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shown_version_is_the_full_stamp_and_the_build_date() {
        assert_eq!(VERSION, format!("{} ({}) (built {})", update::FULL_VERSION, env!("SWARM_BUILD_NUMBER"), BUILT));
        assert_eq!(manual::version(), format!("Version {VERSION}"));
        assert_eq!(update::FULL_VERSION, env!("SWARM_VERSION"));
        // The updater compares the bare stamp. The date around it is not a release.
        assert!(!update::FULL_VERSION.contains(' '));
        assert!(!update::newer(update::FULL_VERSION, VERSION));
        match &manual::get().sections[0].blocks[0] {
            manual::Block::Para(text) => assert_eq!(text, &manual::version()),
            other => panic!("the manual should open with the version, not {other:?}"),
        }
    }
}

#[cfg(test)]
mod version_stamp {
    include!("../version_stamp.rs");

    #[test]
    fn a_tag_is_kept_and_anything_else_is_the_cargo_version() {
        assert_eq!(stamped_version(Some("v4.0.5"), "4.0.0"), "4.0.5");
        assert_eq!(stamped_version(Some("4.0.5"), "4.0.0"), "4.0.5");
        assert_eq!(stamped_version(Some("  v4.0.5\n"), "4.0.0"), "4.0.5");
        assert_eq!(stamped_version(Some("v4.0.5-rc1"), "4.0.0"), "4.0.5-rc1");
        assert_eq!(stamped_version(Some("v4"), "4.0.0"), "4");
        assert_eq!(stamped_version(None, "4.0.0"), "4.0.0");
        assert_eq!(stamped_version(Some(""), "4.0.0"), "4.0.0");
        assert_eq!(stamped_version(Some("   "), "4.0.0"), "4.0.0");
        assert_eq!(stamped_version(Some("v"), "4.0.0"), "4.0.0");
        assert_eq!(stamped_version(Some("not-a-version"), "4.0.0"), "4.0.0");
        assert_eq!(stamped_version(Some("V4.0.5"), "4.0.0"), "4.0.0");
    }

    #[test]
    fn the_build_number_is_digits_or_zero() {
        assert_eq!(stamped_build_number(Some("152")), "152");
        assert_eq!(stamped_build_number(Some("  152  ")), "152");
        assert_eq!(stamped_build_number(Some("152\n")), "152");
        assert_eq!(stamped_build_number(Some("\n152\n")), "152");
        assert_eq!(stamped_build_number(Some("0152")), "152");
        assert_eq!(stamped_build_number(Some("000152")), "152");
        assert_eq!(stamped_build_number(Some("1")), "1");
        assert_eq!(stamped_build_number(Some("0")), "0");
        assert_eq!(stamped_build_number(Some("00")), "0");
        assert_eq!(stamped_build_number(Some("")), "0");
        assert_eq!(stamped_build_number(Some("   ")), "0");
        assert_eq!(stamped_build_number(Some("4.0.9")), "0");
        assert_eq!(stamped_build_number(Some("v152")), "0");
        assert_eq!(stamped_build_number(Some("-1")), "0");
        assert_eq!(stamped_build_number(Some("152abc")), "0");
        assert_eq!(stamped_build_number(Some("15\n2")), "0");
        assert_eq!(stamped_build_number(Some("+152")), "0");
        assert_eq!(stamped_build_number(None), "0");
    }
}
