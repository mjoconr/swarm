//! The iPhone app. On iOS it opens the shared phone window (the same one
//! Android uses) and leaves the platform pieces that are still to be
//! written as explicit gaps: links, the ringtone, notifications, and
//! CallKit. Call audio is a VoiceProcessingIO unit and video is
//! VideoToolbox, both in `swarm-app`. The camera is AVFoundation.
//! Screen sharing is ReplayKit.
//!
//! On any other system the binary only says how to build the real one.

fn main() {
    #[cfg(target_os = "ios")]
    {
        if let Err(e) = phone() {
            eprintln!("swarm: {e:#}");
            std::process::exit(1);
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        eprintln!("swarm-ios is the iPhone app. Build it on macOS with tools/build-ios.sh.");
        std::process::exit(1);
    }
}

/// Hooks the phone's gaps, then runs the window until it's closed.
#[cfg(target_os = "ios")]
fn phone() -> anyhow::Result<()> {
    // TODO(ios): UIApplication.shared.open.
    swarm_app::links::set_phone(|url| {
        eprintln!("swarm: TODO(ios): not opening {url}");
    });
    // TODO(ios): play these samples with an AVAudioSession.
    swarm_app::ringtone::set_phone(|what| {
        eprintln!("swarm: TODO(ios): ringtone not played ({what:?})");
    });
    // TODO(ios): UserNotifications. A banner while the app is open is
    // the small piece; waking for one while iOS has suspended the app
    // is the design question in docs/IOS.md.
    swarm_desktop::set_notifier(|notice| {
        eprintln!("swarm: TODO(ios): notification not shown ({notice:?})");
    });
    // TODO(ios): CallKit. Phase 1 does not ring in the background.
    swarm_desktop::set_call_hook(|call| {
        eprintln!(
            "swarm: TODO(ios): call not given to CallKit (underway={}, camera={}, video={})",
            call.underway, call.camera, call.video
        );
    });
    swarm_desktop::run_ios()
}
