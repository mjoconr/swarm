//! Start Swarm when the person logs in. A LaunchAgent on macOS, the
//! per-user Run key on Windows, and an autostart desktop file on Linux.
//! Off unless turned on. Quitting Swarm still quits it: the next login
//! starts it again.

use std::io;
use std::path::{Path, PathBuf};

const LABEL: &str = "com.cwne88.swarm";

/// The LaunchAgent plist for `exe`.
pub fn launch_agent(exe: &Path) -> String {
    let exe = xml_escape(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
</dict>
</plist>
"#
    )
}

/// The XDG autostart file for `exe`.
pub fn autostart_desktop(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Swarm\nComment=Private messages, calls and files\nExec={}\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    )
}

/// The Run key's value: a quoted path, so a space in it stays one argument.
pub fn windows_run_value(exe: &Path) -> String {
    format!("\"{}\"", exe.display().to_string().replace('"', ""))
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Where the login item is written under `home`.
pub fn item_path(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
    } else if cfg!(windows) {
        home.join("AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/Swarm.cmd")
    } else {
        home.join(".config/autostart/swarm.desktop")
    }
}

/// Writes the login item for `exe` under `home`. On Windows the Run key
/// is what actually starts it; the Startup command is the same idea for
/// a test, and `set_run` writes the registry when this is Windows.
pub fn install(home: &Path, exe: &Path) -> io::Result<PathBuf> {
    let path = item_path(home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = if cfg!(target_os = "macos") {
        launch_agent(exe)
    } else if cfg!(windows) {
        format!("@echo off\r\nstart \"\" {}\r\n", windows_run_value(exe))
    } else {
        autostart_desktop(exe)
    };
    std::fs::write(&path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
    }
    Ok(path)
}

pub fn remove(home: &Path) -> io::Result<()> {
    let path = item_path(home);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn installed(home: &Path) -> bool {
    item_path(home).is_file()
}

/// Turns starting at login on, for this program.
pub fn enable() -> Result<(), String> {
    let home = crate::dirs_home().ok_or_else(|| "no home folder, so Swarm can't start at login".to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
    install(&home, &exe).map_err(|e| format!("couldn't set Swarm to start at login: {e}"))?;
    #[cfg(target_os = "macos")]
    load_agent(&item_path(&home));
    #[cfg(windows)]
    set_run(true, &exe).map_err(|e| format!("couldn't set Swarm to start at login: {e}"))?;
    Ok(())
}

/// Turns starting at login off.
pub fn disable() -> Result<(), String> {
    let Some(home) = crate::dirs_home() else { return Ok(()) };
    #[cfg(target_os = "macos")]
    unload_agent(&item_path(&home));
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            let _ = set_run(false, &exe);
        }
    }
    remove(&home).map_err(|e| format!("couldn't stop Swarm starting at login: {e}"))
}

pub fn enabled() -> bool {
    crate::dirs_home().is_some_and(|home| installed(&home))
}

#[cfg(target_os = "macos")]
fn load_agent(plist: &Path) {
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}");
    let path = plist.display().to_string();
    let _ = std::process::Command::new("/bin/launchctl").args(["bootout", &target, &path]).status();
    let _ = std::process::Command::new("/bin/launchctl").args(["bootstrap", &target, &path]).status();
}

#[cfg(target_os = "macos")]
fn unload_agent(plist: &Path) {
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}");
    let _ = std::process::Command::new("/bin/launchctl").args(["bootout", &target, &plist.display().to_string()]).status();
}

#[cfg(windows)]
fn set_run(on: bool, exe: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run".encode_utf16().chain([0]).collect();
    let name: Vec<u16> = "Swarm".encode_utf16().chain([0]).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: the key name is NUL-terminated, and the handle is closed below.
    let created = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE, std::ptr::null(), &mut key, std::ptr::null_mut()) };
    if created != 0 {
        return Err(io::Error::from_raw_os_error(created));
    }
    let result = if on {
        let value: Vec<u16> = windows_run_value(exe).encode_utf16().chain([0]).collect();
        unsafe { RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) }
    } else {
        unsafe { RegDeleteValueW(key, name.as_ptr()) }
    };
    unsafe { RegCloseKey(key) };
    if result == 0 || (!on && result == 2) {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_item_names_the_program_and_can_be_removed() {
        let home = std::env::temp_dir().join(format!("swarm-login-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exe = Path::new("/Applications/Swarm.app/Contents/MacOS/swarm");
        let path = install(&home, exe).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        if cfg!(target_os = "macos") {
            assert!(text.contains("com.cwne88.swarm"));
            assert!(text.contains("/Applications/Swarm.app/Contents/MacOS/swarm"));
            assert!(text.contains("<key>RunAtLoad</key>"));
            assert!(!text.contains("<key>KeepAlive</key>"), "quitting stays quit until the next login");
        } else if cfg!(windows) {
            assert!(text.contains("swarm"));
        } else {
            assert!(text.contains("Exec=/Applications/Swarm.app/Contents/MacOS/swarm"));
            assert!(text.contains("X-GNOME-Autostart-enabled=true"));
        }
        assert!(installed(&home));
        remove(&home).unwrap();
        assert!(!installed(&home));
        remove(&home).unwrap();
        let agent = launch_agent(Path::new("/Apps/A&B.app/Contents/MacOS/swarm"));
        assert!(agent.contains("/Apps/A&amp;B.app/"));
        assert_eq!(windows_run_value(Path::new(r"C:\Program Files\Swarm\swarm.exe")), r#""C:\Program Files\Swarm\swarm.exe""#);
        let _ = std::fs::remove_dir_all(&home);
    }
}
