//! Embeds the application icon in swarm.exe. Other targets have nothing
//! to compile here. The Windows build is cross-compiled with MinGW-w64
//! (tools/build-windows.sh); windres from that toolchain turns the icon
//! into a COFF object and the linker pulls it into the executable.
//! WINDRES overrides the windres binary name.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") {
        embed_windows_icon(&target);
    }
}

fn embed_windows_icon(target: &str) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico = manifest.join("../assets/icon/windows/swarm.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    let ico = ico.canonicalize().unwrap_or_else(|_| {
        panic!(
            "missing {}. Run tools/generate-icons.py",
            manifest.join("../assets/icon/windows/swarm.ico").display()
        )
    });

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out.join("swarm-icon.rc");
    let object = out.join("swarm-icon.o");
    // windres runs a preprocessor unless told not to. The file has no
    // macros, and `cat` keeps a cross build from needing the preprocessor
    // to understand the path. Forward slashes: windres is happy with them
    // on Windows too.
    let icon_path = ico.to_string_lossy().replace('\\', "/");
    std::fs::write(&rc_path, format!("1 ICON \"{icon_path}\"\n"))
        .expect("writing the icon resource script");

    let windres = windres_bin(target);
    let status = Command::new(&windres)
        .args(["--output-format", "coff", "--preprocessor", "cat"])
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&object)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => panic!("{windres} failed ({status}) while embedding the icon"),
        Err(error) => panic!(
            "could not run {windres} ({error}). The Windows build needs MinGW-w64's windres, \
             from gcc-mingw-w64, or set WINDRES to it."
        ),
    }
    println!("cargo:rustc-link-arg-bins={}", object.display());
}

fn windres_bin(target: &str) -> String {
    if let Ok(chosen) = std::env::var("WINDRES") {
        if !chosen.is_empty() {
            return chosen;
        }
    }
    // The Debian cross tools are named for the MinGW triplet, which is
    // not the Rust target triplet (x86_64-pc-windows-gnu vs x86_64-w64-mingw32).
    if target == "x86_64-pc-windows-gnu" {
        "x86_64-w64-mingw32-windres".to_string()
    } else if target == "aarch64-pc-windows-gnu" {
        "aarch64-w64-mingw32-windres".to_string()
    } else {
        "windres".to_string()
    }
}
