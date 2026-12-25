//! Stamps the build with when it was made (`swarm_app::BUILT`), which
//! release it is (`SWARM_VERSION`), and the build number
//! (`SWARM_BUILD_NUMBER`). Those are shown together as
//! `swarm_app::VERSION`. A tag's `SWARM_RELEASE_VERSION` is the release.
//! Any other build uses the Cargo package version. The build number is
//! the Actions run number, or 0. The updater compares the bare stamp,
//! not the number or the words around it. Made again whenever the source
//! of any part of Swarm changes, so a build says when its code was last built.

include!("version_stamp.rs");

fn main() {
    for dir in ["src", "manual", "Cargo.toml", "../core/src", "../cli/src", "../desktop/src", "../desktop/ui", "../android/src", "../packaging/update/minisign.pub"] {
        println!("cargo:rerun-if-changed={dir}");
    }
    let local = std::process::Command::new("date").arg("+%Y-%m-%d %H:%M").output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let built = local.filter(|s| !s.is_empty()).unwrap_or_else(utc_now);
    println!("cargo:rustc-env=SWARM_BUILT={built}");
    println!("cargo:rerun-if-changed=version_stamp.rs");
    println!("cargo:rerun-if-env-changed=SWARM_RELEASE_VERSION");
    println!("cargo:rerun-if-env-changed=SWARM_BUILD_NUMBER");
    let release = std::env::var("SWARM_RELEASE_VERSION").ok();
    let cargo = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let version = stamped_version(release.as_deref(), &cargo);
    println!("cargo:rustc-env=SWARM_VERSION={version}");
    let build = std::env::var("SWARM_BUILD_NUMBER").ok();
    let build_number = stamped_build_number(build.as_deref());
    println!("cargo:rustc-env=SWARM_BUILD_NUMBER={build_number}");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "macos" {
        println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
        let target = std::env::var("TARGET").expect("Cargo target");
        let minimum = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "14.0".into());
        let version = format!("-mmacosx-version-min={minimum}");
        build_apple(
            "macosx",
            &["-target", &target, &version],
            "swarm_macos",
            &["camera_macos", "filedialog_macos", "screen_macos", "privacy_macos", "remote_macos"],
            &["AppKit", "AVFoundation", "ApplicationServices", "CoreGraphics", "CoreMedia", "CoreVideo", "Foundation", "ScreenCaptureKit"],
        );
    }
    if os == "ios" {
        println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
        let target = std::env::var("TARGET").expect("Cargo target");
        let (sdk, clang_target) = ios_clang_target(&target);
        // AudioToolbox and CoreAudio are the call's VoiceProcessingIO unit.
        // AVFAudio is the audio session. VideoToolbox encodes and decodes
        // a call's pictures; the camera already links the rest.
        build_apple(
            sdk,
            &["-target", &clang_target],
            "swarm_ios",
            &["camera_ios", "clipboard_ios", "audio_ios", "video_ios", "screen_ios"],
            &["AVFoundation", "AVFAudio", "Accelerate", "AudioToolbox", "CoreAudio", "CoreMedia", "CoreVideo", "Foundation", "ImageIO", "ReplayKit", "UIKit", "VideoToolbox"],
        );
        build_ios_screen_support(sdk, &clang_target);
    }
}

/// Clang's target for a Rust iOS triple. The simulator triples are not
/// the names clang accepts (`aarch64-apple-ios-sim`, and `x86_64-apple-ios`
/// which is the Intel simulator).
#[allow(dead_code)]
fn ios_clang_target(rust_target: &str) -> (&'static str, String) {
    let simulator = rust_target.ends_with("-sim") || rust_target == "x86_64-apple-ios";
    let arch = if rust_target.starts_with("aarch64") {
        "arm64"
    } else if rust_target.starts_with("x86_64") {
        "x86_64"
    } else {
        panic!("unsupported iOS target {rust_target}");
    };
    let clang = if simulator { format!("{arch}-apple-ios16.0-simulator") } else { format!("{arch}-apple-ios16.0") };
    (if simulator { "iphonesimulator" } else { "iphoneos" }, clang)
}

/// ReplayKit frame conversion and App Group names live in `ios/`, shared
/// with the Broadcast Upload Extension. Compile them into the app too.
fn build_ios_screen_support(sdk: &str, clang_target: &str) {
    use std::path::PathBuf;
    use std::process::Command;

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    let mut objects = Vec::new();
    for name in ["screen_frame", "screen_ipc"] {
        let source = format!("../ios/{name}.m");
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rerun-if-changed=../ios/{name}.h");
        let object = out.join(format!("{name}.o"));
        let status = Command::new("xcrun")
            .args(["--sdk", sdk, "clang"])
            .args(["-target", clang_target, "-fobjc-arc", "-fblocks", "-O2", "-Werror=unguarded-availability", "-I", "../ios", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("starting Apple clang");
        assert!(status.success(), "compiling {source} failed");
        objects.push(object);
    }
    println!("cargo:rerun-if-changed=../ios/screen_ipc.h");
    println!("cargo:rerun-if-changed=../ios/screen_frame.h");
    let status = Command::new("xcrun")
        .args(["--sdk", sdk, "libtool", "-static", "-o"])
        .arg(out.join("libswarm_ios_screen.a"))
        .args(&objects)
        .status()
        .expect("starting Apple libtool");
    assert!(status.success(), "archiving the iOS screen support code failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=swarm_ios_screen");
}

fn build_apple(sdk: &str, target_args: &[&str], library: &str, sources: &[&str], frameworks: &[&str]) {
    use std::path::PathBuf;
    use std::process::Command;

    println!("cargo:rerun-if-env-changed=SDKROOT");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    let mut objects = Vec::new();
    for name in sources {
        let source = format!("src/{name}.m");
        println!("cargo:rerun-if-changed={source}");
        let object = out.join(format!("{name}.o"));
        let status = Command::new("xcrun")
            .args(["--sdk", sdk, "clang"])
            .args(target_args)
            .args(["-fobjc-arc", "-fblocks", "-O2", "-Werror=unguarded-availability", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("starting Apple clang");
        assert!(status.success(), "compiling {source} failed");
        objects.push(object);
    }

    let status = Command::new("xcrun")
        .args(["--sdk", sdk, "libtool", "-static", "-o"])
        .arg(out.join(format!("lib{library}.a")))
        .args(objects)
        .status()
        .expect("starting Apple libtool");
    assert!(status.success(), "archiving the {sdk} support code failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={library}");
    for framework in frameworks {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}

fn utc_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, rest % 3600 / 60)
}
