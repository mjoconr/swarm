//! The passphrase, remembered on this computer, in the login keychain
//! (macOS), Credential Manager (Windows) or the Secret Service (Linux).
//! It is only written when asked for. A login unlocks the store, so
//! Swarm can open itself once the person has logged in. Nothing is
//! written to Swarm's own files.

use std::path::Path;
use std::sync::Mutex;
use swarm_core::identity::Identity;

/// Whether a passphrase is remembered, once that has been asked. The
/// window asks on every redraw; the keychain is not read again for that.
static REMEMBERED: Mutex<Option<bool>> = Mutex::new(None);

fn cached_remembered() -> Option<bool> {
    *REMEMBERED.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_remembered(on: bool) {
    *REMEMBERED.lock().unwrap_or_else(|e| e.into_inner()) = Some(on);
}

/// Read the keychain once, off the thread that draws the window. Later
/// `remembered` calls use what this found, and `save` and `forget`
/// update it.
pub fn prime() {
    set_remembered(OsStore::current().load().is_some());
}

use crate::launch::{self, UnlockFailed};

const SERVICE: &str = "com.cwne88.swarm";

/// Where the passphrase is kept, in a sentence: a phone, or a computer.
fn place() -> &'static str {
    if cfg!(target_os = "ios") { "phone" } else { "computer" }
}

/// Where a remembered passphrase is kept. Tests use a memory one; the
/// app uses the operating system's.
pub trait Store {
    fn load(&self) -> Option<String>;
    fn save(&self, passphrase: &str) -> Result<(), String>;
    fn forget(&self) -> Result<(), String>;
}

/// The operating system's store, for this data folder (two folders
/// don't share a passphrase).
pub struct OsStore {
    account: String,
}

impl OsStore {
    pub fn for_dir(dir: &Path) -> OsStore {
        OsStore { account: format!("passphrase:{}", dir.display()) }
    }

    pub fn current() -> OsStore {
        Self::for_dir(&crate::data_dir())
    }
}

impl Store for OsStore {
    fn load(&self) -> Option<String> {
        let entry = keyring::Entry::new(SERVICE, &self.account).ok()?;
        entry.get_password().ok()
    }

    fn save(&self, passphrase: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE, &self.account).map_err(|e| e.to_string())?;
        entry.set_password(passphrase).map_err(|e| e.to_string())?;
        set_remembered(true);
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE, &self.account).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) => {
                set_remembered(false);
                Ok(())
            }
            Err(keyring::Error::NoEntry) => {
                set_remembered(false);
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// A store that keeps the passphrase in memory. For tests.
#[derive(Default)]
pub struct MemoryStore {
    passphrase: std::sync::Mutex<Option<String>>,
}

impl Store for MemoryStore {
    fn load(&self) -> Option<String> {
        self.passphrase.lock().ok()?.clone()
    }

    fn save(&self, passphrase: &str) -> Result<(), String> {
        *self.passphrase.lock().map_err(|e| e.to_string())? = Some(passphrase.to_string());
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        *self.passphrase.lock().map_err(|e| e.to_string())? = None;
        Ok(())
    }
}

pub fn load() -> Option<String> {
    let passphrase = OsStore::current().load();
    set_remembered(passphrase.is_some());
    passphrase
}

pub fn save(passphrase: &str) -> Result<(), String> {
    OsStore::current().save(passphrase)
}

pub fn forget() -> Result<(), String> {
    OsStore::current().forget()
}

/// Whether a passphrase is remembered for this data folder. The keychain
/// is read once; `save` and `forget` keep the answer up to date.
pub fn remembered() -> bool {
    if let Some(on) = cached_remembered() {
        return on;
    }
    prime();
    cached_remembered().unwrap_or(false)
}

/// Opens the identity at `path` with the passphrase in `store`.
/// `Ok(None)`: nothing is remembered. A remembered passphrase that no
/// longer opens it is forgotten, and the error says so.
pub fn open_with(path: &Path, store: &impl Store) -> Result<Option<Identity>, String> {
    let Some(passphrase) = store.load() else { return Ok(None) };
    match launch::unlock(path, &passphrase) {
        Ok(identity) => Ok(Some(identity)),
        Err(UnlockFailed::WrongPassphrase) => {
            let _ = store.forget();
            Err(format!("the passphrase remembered on this {} no longer opens Swarm", place()))
        }
        Err(UnlockFailed::Other(e)) => Err(format!("{e:#}")),
    }
}

pub fn open_saved(path: &Path) -> Result<Option<Identity>, String> {
    open_with(path, &OsStore::current())
}

/// After a passphrase has been accepted: remember it, and start at
/// login, as ticked. Either may be left unticked.
pub fn keep(passphrase: &str, remember: bool, at_login: bool) -> Option<String> {
    let mut notes = Vec::new();
    if remember {
        if let Err(e) = save(passphrase) {
            notes.push(format!("the passphrase couldn't be saved on this {}: {e}", place()));
        }
    }
    if at_login {
        if let Err(e) = crate::login::enable() {
            notes.push(e);
        }
    }
    if notes.is_empty() { None } else { Some(notes.join(" ")) }
}

/// The passphrase was changed. If one was remembered, remember the new
/// one; otherwise leave the store empty.
pub fn replace_if_remembered(passphrase: &str) {
    if remembered() {
        let _ = save(passphrase);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remembered_passphrase_opens_it_and_a_wrong_one_is_forgotten() {
        let dir = std::env::temp_dir().join(format!("swarm-secret-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("identity");
        let identity = launch::create_identity(&path, "correct horse battery staple").unwrap();
        let store = MemoryStore::default();
        assert!(open_with(&path, &store).unwrap().is_none(), "nothing remembered yet");
        store.save("correct horse battery staple").unwrap();
        assert_eq!(open_with(&path, &store).unwrap().unwrap().public_key_bytes(), identity.public_key_bytes());
        store.save("no longer the passphrase").unwrap();
        let err = match open_with(&path, &store) {
            Err(err) => err,
            Ok(_) => panic!("a wrong passphrase must not open it"),
        };
        assert!(err.contains("no longer opens"));
        assert!(store.load().is_none(), "a passphrase that doesn't open it is forgotten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembered_follows_the_cached_flag_save_and_forget_update() {
        set_remembered(false);
        assert!(!remembered(), "nothing remembered");
        set_remembered(true);
        assert!(remembered(), "save records that a passphrase is kept");
        set_remembered(false);
        assert!(!remembered(), "forget records that it is gone");
    }
}
