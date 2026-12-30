//! The passphrase, remembered on this computer, in the login keychain
//! (macOS), the iPhone Keychain, Credential Manager (Windows) or the
//! Secret Service (Linux). It is only written when asked for. A login
//! unlocks the store, so Swarm can open itself once the person has
//! logged in. Nothing is written to Swarm's own files.
//!
//! On iPhone the Keychain account is the stable name `passphrase`.
//! The data folder sits under `/var/mobile/Containers/Data/Application/<UUID>/`,
//! and that UUID changes when the app is reinstalled, so putting the
//! folder in the account name lost the saved item. A leftover
//! `passphrase:{folder}` entry is read once and written under the
//! stable name.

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
/// update it. A Keychain error is logged; `open_saved` reports it
/// rather than treating it as "nothing remembered". The cache is still
/// filled so the window does not poll the Keychain on every redraw.
pub fn prime() {
    match OsStore::current().load() {
        Ok(passphrase) => set_remembered(passphrase.is_some()),
        Err(e) => {
            eprintln!("swarm: the remembered passphrase couldn't be read: {e}");
            set_remembered(false);
        }
    }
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
    fn load(&self) -> Result<Option<String>, String>;
    fn save(&self, passphrase: &str) -> Result<(), String>;
    fn forget(&self) -> Result<(), String>;
}

/// Keychain account for a remembered passphrase. iPhone uses a stable
/// name: the data folder's container UUID changes across reinstalls.
/// Other systems keep the folder in the name so two folders don't share
/// a passphrase.
pub fn account_name(dir: &Path, ios: bool) -> String {
    if ios {
        "passphrase".into()
    } else {
        legacy_account_name(dir)
    }
}

/// The account older iPhone builds used, with the container path in it.
pub fn legacy_account_name(dir: &Path) -> String {
    format!("passphrase:{}", dir.display())
}

/// A Keychain read: missing is `Ok(None)`, anything else is an error
/// rather than "not remembered".
pub fn password_from_read(result: Result<String, KeyringError>) -> Result<Option<String>, String> {
    match result {
        Ok(passphrase) => Ok(Some(passphrase)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(not(target_os = "ios"))]
use keyring::{Entry as KeyringEntry, Error as KeyringError};

#[cfg(target_os = "ios")]
use keyring_core::{Entry as KeyringEntry, Error as KeyringError};

/// Open the platform store, then an entry in it. iPhone has to pick
/// the Keychain store first: keyring 4's v1 wrapper does not.
fn open_entry(account: &str) -> Result<KeyringEntry, String> {
    #[cfg(target_os = "ios")]
    ensure_ios_store()?;
    KeyringEntry::new(SERVICE, account).map_err(|e| e.to_string())
}

#[cfg(target_os = "ios")]
fn ensure_ios_store() -> Result<(), String> {
    use std::sync::OnceLock;
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        let store = apple_native_keyring_store::protected::Store::new().map_err(|e| e.to_string())?;
        keyring_core::set_default_store(store);
        Ok(())
    })
    .clone()
}

/// The operating system's store, for this data folder (two folders
/// don't share a passphrase).
pub struct OsStore {
    account: String,
    /// iPhone: the account an older build wrote, tried once if the
    /// stable name is empty.
    legacy: Option<String>,
}

impl OsStore {
    pub fn for_dir(dir: &Path) -> OsStore {
        let ios = cfg!(target_os = "ios");
        OsStore {
            account: account_name(dir, ios),
            legacy: ios.then(|| legacy_account_name(dir)),
        }
    }

    pub fn current() -> OsStore {
        Self::for_dir(&crate::data_dir())
    }

    fn read_account(account: &str) -> Result<Option<String>, String> {
        let entry = open_entry(account)?;
        password_from_read(entry.get_password())
    }

    fn delete_account(account: &str) -> Result<(), String> {
        let entry = open_entry(account)?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

impl Store for OsStore {
    fn load(&self) -> Result<Option<String>, String> {
        if let Some(passphrase) = Self::read_account(&self.account)? {
            return Ok(Some(passphrase));
        }
        let Some(legacy) = &self.legacy else {
            return Ok(None);
        };
        let Some(passphrase) = Self::read_account(legacy)? else {
            return Ok(None);
        };
        // Move it to the stable name so the next container still finds it.
        let _ = self.save(&passphrase);
        let _ = Self::delete_account(legacy);
        Ok(Some(passphrase))
    }

    fn save(&self, passphrase: &str) -> Result<(), String> {
        let entry = open_entry(&self.account)?;
        entry.set_password(passphrase).map_err(|e| e.to_string())?;
        set_remembered(true);
        Ok(())
    }

    fn forget(&self) -> Result<(), String> {
        Self::delete_account(&self.account)?;
        if let Some(legacy) = &self.legacy {
            Self::delete_account(legacy)?;
        }
        set_remembered(false);
        Ok(())
    }
}

/// A store that keeps the passphrase in memory. For tests.
#[derive(Default)]
pub struct MemoryStore {
    passphrase: std::sync::Mutex<Option<String>>,
}

impl Store for MemoryStore {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(self.passphrase.lock().ok().and_then(|held| held.clone()))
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
    match OsStore::current().load() {
        Ok(passphrase) => {
            set_remembered(passphrase.is_some());
            passphrase
        }
        Err(e) => {
            eprintln!("swarm: the remembered passphrase couldn't be read: {e}");
            None
        }
    }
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
    let Some(passphrase) = store.load()? else { return Ok(None) };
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
        assert!(store.load().unwrap().is_none(), "a passphrase that doesn't open it is forgotten");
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

    #[test]
    fn iphone_keychain_account_does_not_follow_the_container() {
        let first = Path::new("/var/mobile/Containers/Data/Application/AAAA-1111/Library/Application Support/Swarm");
        let second = Path::new("/var/mobile/Containers/Data/Application/BBBB-2222/Library/Application Support/Swarm");
        assert_eq!(account_name(first, true), "passphrase");
        assert_eq!(account_name(second, true), "passphrase");
        assert_ne!(legacy_account_name(first), legacy_account_name(second));
        assert_eq!(account_name(first, false), legacy_account_name(first));
        assert_ne!(account_name(first, false), account_name(second, false));
    }

    #[test]
    fn a_missing_keychain_item_is_not_remembered_and_other_errors_are_errors() {
        assert_eq!(password_from_read(Ok("secret".into())).unwrap().as_deref(), Some("secret"));
        assert_eq!(password_from_read(Err(KeyringError::NoEntry)).unwrap(), None);
        let err = password_from_read(Err(KeyringError::Invalid("account".into(), "empty".into()))).unwrap_err();
        assert!(!err.is_empty(), "a Keychain error is reported");
        assert_eq!(password_from_read(Err(KeyringError::NoEntry)).unwrap(), None);
    }

    #[test]
    fn a_store_error_is_not_treated_as_nothing_remembered() {
        struct Broken;
        impl Store for Broken {
            fn load(&self) -> Result<Option<String>, String> {
                Err("keychain: -34018".into())
            }
            fn save(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn forget(&self) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("swarm-secret-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("identity");
        launch::create_identity(&path, "correct horse battery staple").unwrap();
        let err = match open_with(&path, &Broken) {
            Err(err) => err,
            Ok(_) => panic!("a Keychain error must not look like nothing remembered"),
        };
        assert!(err.contains("-34018"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
