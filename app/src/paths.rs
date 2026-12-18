//! Where things live: the data folder (see `data_dir`) and the clock.

use std::path::{Path, PathBuf};
use swarm_core::node::Paths;

/// Your home folder: `HOME`, or on Windows `USERPROFILE`
/// (`C:\Users\<you>`), so `~/.swarm` is `C:\Users\<you>\.swarm` there.
/// (Windows looks at `USERPROFILE` first: tools like Git set `HOME`
/// there, sometimes in a Unix-style form.)
pub fn dirs_home() -> Option<PathBuf> {
    let order = if cfg!(windows) { ["USERPROFILE", "HOME"] } else { ["HOME", "USERPROFILE"] };
    order.iter().find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty())).map(PathBuf::from)
}

/// `path` with a leading `~` replaced by the home folder.
pub fn expand_home(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~") {
        if let Some(home) = dirs_home() {
            return rest.components().fold(home, |path, part| path.join(part));
        }
    }
    path.to_path_buf()
}

/// The data folder, everything Swarm keeps:
/// - `SWARM_HOME`, if it's set;
/// - else `~/.swarm`, if there is one (where it always used to be);
/// - else the system's place for it: `~/.config/swarm` on Linux and the
///   like (`$XDG_CONFIG_HOME/swarm` if that's set), `AppData\Local\Swarm`
///   on Windows (not the roaming AppData: a user's keys stay on the
///   machine), `~/Library/Application Support/Swarm` on macOS.
///
/// On Android, the app's own storage (`HOME` there) holds `.swarm`, and
/// that directory can be created. On iOS, `HOME` is the app container and
/// its root is not writable: creating `$HOME/.swarm` fails with
/// `Operation not permitted` (os error 1). The data folder is
/// `$HOME/Library/Application Support/Swarm` instead (`Library` is one of
/// the directories iOS creates, and `Application Support` is made if it
/// isn't there). An older build that already has `$HOME/.swarm` keeps it.
/// Received files go in `Documents`, and short-lived files in `tmp` (see
/// `save_folder` and `ios_tmpdir_fallback`). `SWARM_HOME` still wins.
pub fn data_dir() -> PathBuf {
    // On iOS only a directory counts. A name at the container root that
    // isn't a folder isn't an older data folder, and trying to make
    // `.swarm` there is what the sandbox refuses.
    let there = |path: &Path| {
        if system() == System::Ios {
            path.is_dir()
        } else {
            path.exists()
        }
    };
    choose_data_dir(
        system(),
        |name| std::env::var_os(name).filter(|v| !v.is_empty()),
        dirs_home(),
        there,
    )
}

fn system() -> System {
    if cfg!(target_os = "android") {
        System::Android
    } else if cfg!(target_os = "ios") {
        System::Ios
    } else if cfg!(windows) {
        System::Windows
    } else if cfg!(target_os = "macos") {
        System::Mac
    } else {
        System::Unix
    }
}

#[derive(Clone, Copy, PartialEq)]
enum System {
    Android,
    Ios,
    Windows,
    Mac,
    Unix,
}

/// `data_dir`'s choice, on `os`, given what `var` says each environment
/// variable is, the home folder, and what `exists`.
fn choose_data_dir(
    os: System,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let in_home = |rest: &Path| home.as_ref().map(|home| rest.components().fold(home.clone(), |path, part| path.join(part)));
    if let Some(dir) = var("SWARM_HOME") {
        let dir = PathBuf::from(dir);
        return dir.strip_prefix("~").ok().and_then(in_home).unwrap_or(dir);
    }
    let old = in_home(Path::new(".swarm")).unwrap_or_else(|| PathBuf::from(".swarm"));
    // Android's storage root is writable, so `.swarm` is always the folder.
    // Everywhere else, including iOS, an existing `.swarm` is kept. A fresh
    // iOS install does not make one: the container root refuses it.
    if os == System::Android || exists(&old) {
        return old;
    }
    let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let system = match os {
        System::Windows => absolute("LOCALAPPDATA").map(|dir| dir.join("Swarm")),
        System::Mac => in_home(Path::new("Library/Application Support/Swarm")),
        System::Ios => Some(
            in_home(Path::new("Library/Application Support/Swarm"))
                .unwrap_or_else(|| PathBuf::from("Library/Application Support/Swarm")),
        ),
        _ => absolute("XDG_CONFIG_HOME")
            .or_else(|| in_home(Path::new(".config")))
            .map(|dir| dir.join("swarm")),
    };
    system.unwrap_or(old)
}

/// Makes `path`, and any parent that isn't there yet.
///
/// On iOS this does not `mkdir` a directory that already exists. The
/// container root answers `mkdir` with EPERM even when the directory is
/// already there. `Library` is already there; `Application Support`
/// often isn't, and only the missing part is created.
pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "ios")]
    {
        ensure_missing(path)
    }
    #[cfg(not(target_os = "ios"))]
    {
        std::fs::create_dir_all(path)
    }
}

/// Creates `path` by making only the components that aren't directories
/// yet, starting from the first ancestor that already is one.
#[cfg(any(test, target_os = "ios"))]
fn ensure_missing(path: &Path) -> std::io::Result<()> {
    if path.as_os_str().is_empty() || path.is_dir() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cursor = path;
    loop {
        if cursor.as_os_str().is_empty() || cursor.is_dir() {
            break;
        }
        missing.push(cursor.to_path_buf());
        cursor = match cursor.parent() {
            Some(parent) if parent != cursor => parent,
            _ => break,
        };
    }
    for dir in missing.into_iter().rev() {
        if dir.is_dir() {
            continue;
        }
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || dir.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    if path.is_dir() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("creating {}", path.display()),
        ))
    }
}

/// The container `tmp` to use when iOS hasn't set `TMPDIR`. `None` when
/// `TMPDIR` is already set: that value is the sandbox temporary directory,
/// and it isn't replaced. `/tmp` is outside the sandbox, so it isn't the
/// fallback either.
#[cfg(any(test, target_os = "ios"))]
pub fn ios_tmpdir_fallback(
    tmpdir: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if tmpdir.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    Some(home.unwrap_or(Path::new("/")).join("tmp"))
}

/// Where everything lives, in the data folder.
pub fn paths() -> Paths {
    Paths::new(data_dir())
}

pub use swarm_core::unix_now;

/// Your home folder, or the top of the file system if there's none.
pub fn home() -> PathBuf {
    dirs_home().unwrap_or_else(|| PathBuf::from("/"))
}

/// Where a file offered to you is first suggested to go: where the last
/// one went, else your Downloads folder, else your home folder.
///
/// On iOS the container root can't hold a new `Downloads`, and the file
/// picker isn't wired up, so an accepted file is saved in `Documents`
/// (the container directory iOS keeps writable for the person's files).
/// A remembered folder is used only when it already sits in `Documents`,
/// `Library` or `tmp`.
pub fn save_folder() -> PathBuf {
    let os = system();
    let home_dir = dirs_home();
    if let Some(set) = swarm_core::settings::get(&paths().settings(), "downloads") {
        let path = PathBuf::from(&set);
        if os != System::Ios || ios_save_ok(&path, home_dir.as_deref()) {
            return path;
        }
    }
    choose_save_folder(os, home_dir, |path| path.is_dir())
}

fn choose_save_folder(
    os: System,
    home: Option<PathBuf>,
    is_dir: impl Fn(&Path) -> bool,
) -> PathBuf {
    let home = home.unwrap_or_else(|| PathBuf::from("/"));
    if os == System::Ios {
        return home.join("Documents");
    }
    let downloads = home.join("Downloads");
    if is_dir(&downloads) {
        downloads
    } else {
        home
    }
}

/// Whether a remembered downloads folder can be written on iOS. The
/// container root, and a new name beside `Documents`, cannot.
fn ios_save_ok(path: &Path, home: Option<&Path>) -> bool {
    let rel = match home {
        Some(home) => match path.strip_prefix(home) {
            Ok(rest) => rest,
            // An absolute path outside the container was chosen on purpose.
            Err(_) => return path.is_absolute(),
        },
        None => path,
    };
    matches!(rel.components().next(), Some(c) if matches!(c.as_os_str().to_str(), Some("Documents" | "Library" | "tmp")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(v))
    }

    /// A new user's folder is the system's place for it; one who already
    /// has ~/.swarm keeps it; SWARM_HOME says otherwise for anyone.
    #[test]
    fn the_data_folder_is_the_systems_unless_there_is_one_already() {
        let home = || Some(PathBuf::from("/home/ann"));
        let none = |_: &Path| false;
        assert_eq!(choose_data_dir(System::Unix, env(&[]), home(), none), PathBuf::from("/home/ann/.config/swarm"));
        assert_eq!(choose_data_dir(System::Unix, env(&[("XDG_CONFIG_HOME", "/data/cfg")]), home(), none), PathBuf::from("/data/cfg/swarm"));
        assert_eq!(choose_data_dir(System::Unix, env(&[("XDG_CONFIG_HOME", "relative")]), home(), none), PathBuf::from("/home/ann/.config/swarm"), "not a relative one");
        assert_eq!(choose_data_dir(System::Mac, env(&[]), home(), none), PathBuf::from("/home/ann/Library/Application Support/Swarm"));
        assert_eq!(choose_data_dir(System::Windows, env(&[("LOCALAPPDATA", "/c/ann/AppData/Local")]), home(), none), PathBuf::from("/c/ann/AppData/Local/Swarm"));
        // Already there: kept, on every system that doesn't always use it.
        let old = |path: &Path| path == Path::new("/home/ann/.swarm");
        for os in [System::Unix, System::Mac, System::Windows, System::Ios] {
            assert_eq!(choose_data_dir(os, env(&[("LOCALAPPDATA", "/c/x")]), home(), old), PathBuf::from("/home/ann/.swarm"));
        }
        assert_eq!(choose_data_dir(System::Android, env(&[]), home(), none), PathBuf::from("/home/ann/.swarm"), "the app's own storage, as ever");
        assert_eq!(choose_data_dir(System::Ios, env(&[]), home(), none), PathBuf::from("/home/ann/Library/Application Support/Swarm"), "not the container root");
        // Said: wherever that is, even with ~/.swarm there.
        assert_eq!(choose_data_dir(System::Unix, env(&[("SWARM_HOME", "/srv/swarm")]), home(), old), PathBuf::from("/srv/swarm"));
        assert_eq!(choose_data_dir(System::Unix, env(&[("SWARM_HOME", "~/elsewhere")]), home(), none), PathBuf::from("/home/ann/elsewhere"));
    }

    /// iOS can't create `$HOME/.swarm`. The data folder is Application
    /// Support, an older `.swarm` is kept, and `SWARM_HOME` still says
    /// otherwise. Linux, macOS and Windows are covered above and stay put.
    #[test]
    fn ios_keeps_its_files_off_the_container_root() {
        let home = || {
            Some(PathBuf::from(
                "/private/var/mobile/Containers/Data/Application/UUID",
            ))
        };
        let none = |_: &Path| false;
        let support = PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/Library/Application Support/Swarm");
        assert_eq!(
            choose_data_dir(System::Ios, env(&[]), home(), none),
            support
        );
        assert_ne!(
            choose_data_dir(System::Ios, env(&[]), home(), none),
            PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/.swarm")
        );
        // XDG and LOCALAPPDATA belong to other systems.
        assert_eq!(
            choose_data_dir(
                System::Ios,
                env(&[("XDG_CONFIG_HOME", "/data/cfg"), ("LOCALAPPDATA", "/c/x")]),
                home(),
                none
            ),
            support
        );
        let old = |path: &Path| path.ends_with(".swarm");
        assert_eq!(
            choose_data_dir(System::Ios, env(&[]), home(), old),
            PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/.swarm"),
            "an earlier build's folder is kept"
        );
        assert_eq!(
            choose_data_dir(
                System::Ios,
                env(&[("SWARM_HOME", "/srv/swarm")]),
                home(),
                old
            ),
            PathBuf::from("/srv/swarm")
        );
        assert_eq!(
            choose_data_dir(
                System::Ios,
                env(&[("SWARM_HOME", "~/elsewhere")]),
                home(),
                none
            ),
            PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/elsewhere")
        );
        assert_eq!(
            choose_data_dir(System::Ios, env(&[]), None, none),
            PathBuf::from("Library/Application Support/Swarm")
        );
        // Same inputs on the other systems: macOS uses that same Library
        // path; Linux and Android do not.
        assert_eq!(
            choose_data_dir(System::Unix, env(&[]), home(), none),
            PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/.config/swarm")
        );
        assert_eq!(
            choose_data_dir(System::Mac, env(&[]), home(), none),
            support
        );
        assert_eq!(
            choose_data_dir(System::Android, env(&[]), home(), none),
            PathBuf::from("/private/var/mobile/Containers/Data/Application/UUID/.swarm")
        );
    }

    /// A received file on iOS goes in Documents. Downloads at the container
    /// root isn't a place iOS will let us make, and a remembered folder
    /// there isn't used. Other systems still prefer Downloads, then home.
    #[test]
    fn a_file_offered_on_ios_is_saved_in_documents() {
        let home = Some(PathBuf::from(
            "/private/var/mobile/Containers/Data/Application/UUID",
        ));
        let root = home.as_deref().unwrap();
        let none = |_: &Path| false;
        let downloads_there = |path: &Path| path.ends_with("Downloads");
        assert_eq!(
            choose_save_folder(System::Ios, home.clone(), none),
            root.join("Documents")
        );
        assert_eq!(
            choose_save_folder(System::Ios, home.clone(), downloads_there),
            root.join("Documents"),
            "even if Downloads is there"
        );
        for os in [System::Unix, System::Mac, System::Windows, System::Android] {
            assert_eq!(
                choose_save_folder(os, home.clone(), downloads_there),
                root.join("Downloads")
            );
            assert_eq!(choose_save_folder(os, home.clone(), none), root);
        }
        assert!(ios_save_ok(&root.join("Documents"), Some(root)));
        assert!(ios_save_ok(&root.join("Documents/Swarm"), Some(root)));
        assert!(ios_save_ok(&root.join("Library/Caches"), Some(root)));
        assert!(ios_save_ok(&root.join("tmp/part"), Some(root)));
        assert!(
            ios_save_ok(Path::new("/srv/files"), Some(root)),
            "outside the container"
        );
        assert!(!ios_save_ok(root, Some(root)), "the container root");
        assert!(!ios_save_ok(&root.join(".swarm"), Some(root)));
        assert!(!ios_save_ok(&root.join("Downloads"), Some(root)));
        assert!(!ios_save_ok(Path::new("Downloads"), Some(root)));
    }

    #[test]
    fn ios_temp_files_use_the_container_tmp_when_tmpdir_is_unset() {
        let home = Path::new("/private/var/mobile/Containers/Data/Application/UUID");
        assert_eq!(
            ios_tmpdir_fallback(None, Some(home)),
            Some(home.join("tmp"))
        );
        assert_eq!(
            ios_tmpdir_fallback(Some(std::ffi::OsStr::new("")), Some(home)),
            Some(home.join("tmp"))
        );
        assert_eq!(
            ios_tmpdir_fallback(
                Some(std::ffi::OsStr::new(
                    "/private/var/mobile/Containers/Data/Application/UUID/tmp"
                )),
                Some(home)
            ),
            None
        );
    }

    /// `Library` can take `Application Support` when the container root
    /// refuses a new name, which is what creating `.swarm` hits on iOS.
    /// An older `.swarm` that is already there can still be written.
    #[cfg(unix)]
    #[test]
    fn application_support_is_made_when_the_container_root_refuses_a_new_name() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("swarm-ios-container-{}", std::process::id()));
        // A previous run may have left the root unwritable.
        if let Ok(meta) = std::fs::metadata(&root) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&root, perms);
        }
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        struct Unlock(PathBuf);
        impl Drop for Unlock {
            fn drop(&mut self) {
                if let Ok(meta) = std::fs::metadata(&self.0) {
                    let mut perms = meta.permissions();
                    perms.set_mode(0o755);
                    let _ = std::fs::set_permissions(&self.0, perms);
                }
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _unlock = Unlock(root.clone());
        std::fs::create_dir_all(root.join("Library")).unwrap();
        std::fs::create_dir_all(root.join("Documents")).unwrap();
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::create_dir(root.join(".swarm")).unwrap();
        std::fs::write(root.join(".swarm/identity"), b"kept").unwrap();
        let mut perms = std::fs::metadata(&root).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&root, perms).unwrap();

        // Root ignores directory mode bits, so this refusal can't be shown there.
        if unsafe { libc::geteuid() } != 0 {
            let refused = std::fs::create_dir(root.join(".swarm-new"));
            assert!(
                refused.is_err(),
                "a new name at the container root is refused, got {refused:?}"
            );
        }

        let fresh = root.join("Library/Application Support/Swarm");
        ensure_missing(&fresh).unwrap();
        std::fs::write(fresh.join("identity"), b"new").unwrap();
        assert_eq!(std::fs::read(fresh.join("identity")).unwrap(), b"new");
        assert_eq!(
            std::fs::read(root.join(".swarm/identity")).unwrap(),
            b"kept"
        );
        ensure_missing(&root.join(".swarm")).unwrap();
        std::fs::write(root.join(".swarm/log"), b"log").unwrap();
        // Making it again is a no-op, including when Application Support
        // was missing the first time and is there now.
        ensure_missing(&fresh).unwrap();
    }
}
