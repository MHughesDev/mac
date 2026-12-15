//! The OSK key: the 64-character string a macOS guest reads from the Apple SMC (QEMU's `isa-applesmc`) to decide
//! whether it runs on a Mac.
//!
//! The key is Apple's, so this repository does not contain it, not even in tests. The emulator asks the person for
//! it **once**, at first setup, and keeps it in the operating system's keychain (Windows Credential Manager, macOS
//! Keychain, the Secret Service on Linux). Rules, enforced here and tested:
//!
//! - It is checked only by format ([`validate_osk`]): 64 printable ASCII characters. The check never repeats the
//!   key, and neither does any error message.
//! - It is never logged (a [`Secret`] has a redacted `Debug`), never written to a file by the emulator and never
//!   committed. The one place it leaves the keychain is QEMU's command line (`-device isa-applesmc,osk=...`), the
//!   only way QEMU takes it; other users on the machine can read a process's arguments, as with any program that
//!   takes a secret that way.
//! - It sits behind the [`OskStore`] trait, so tests use [`MemoryOskStore`] and never touch a real keychain.

use std::fmt;
use std::sync::Mutex;

use super::secret::Secret;
use crate::error::{Error, Result};

/// The length of an OSK key.
pub const OSK_LEN: usize = 64;

/// The keychain service name and the entry's user name.
pub const KEYCHAIN_SERVICE: &str = "macOS Emulator";
pub const KEYCHAIN_USER: &str = "applesmc-osk";

/// Checks the format of an OSK key: exactly [`OSK_LEN`] printable ASCII characters (space to `~`). Surrounding
/// whitespace is the caller's to trim; the error says what is wrong without repeating the key.
pub fn validate_osk(osk: &str) -> Result<()> {
    if osk.len() != OSK_LEN || !osk.is_ascii() {
        return Err(Error::InvalidOsk(format!(
            "it must be exactly {OSK_LEN} ASCII characters; this one has {}",
            osk.chars().count()
        )));
    }
    if let Some(i) = osk.bytes().position(|b| !(0x20..=0x7e).contains(&b)) {
        return Err(Error::InvalidOsk(format!(
            "character {} is not printable",
            i + 1
        )));
    }
    if osk.contains(',') {
        // Cannot be a real key, and a comma would need escaping on QEMU's command line.
        return Err(Error::InvalidOsk(
            "it must not contain a comma; check for a copy-and-paste error".into(),
        ));
    }
    if osk.trim().is_empty() {
        return Err(Error::InvalidOsk("it is blank".into()));
    }
    Ok(())
}

/// Where the OSK key is kept.
pub trait OskStore: Send + Sync + fmt::Debug {
    /// The stored key, or `None` when none was entered yet.
    fn get(&self) -> Result<Option<Secret>>;
    /// Stores the key (after the caller validated it), replacing any earlier one.
    fn set(&self, osk: &Secret) -> Result<()>;
    /// Forgets the key. Succeeds when there is none.
    fn delete(&self) -> Result<()>;
}

/// The operating system's keychain, through the `keyring` crate.
#[derive(Debug, Default)]
pub struct KeyringOskStore {
    entry: std::sync::OnceLock<keyring::Entry>,
}

fn keychain_err(e: keyring::Error) -> Error {
    // `keyring`'s errors never include the stored secret.
    Error::backend("keychain", e.to_string())
}

impl KeyringOskStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(&self) -> Result<&keyring::Entry> {
        if let Some(e) = self.entry.get() {
            return Ok(e);
        }
        let e = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_USER).map_err(keychain_err)?;
        Ok(self.entry.get_or_init(|| e))
    }
}

impl OskStore for KeyringOskStore {
    fn get(&self) -> Result<Option<Secret>> {
        match self.entry()?.get_password() {
            Ok(p) => Ok(Some(Secret::new(p))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_err(e)),
        }
    }

    fn set(&self, osk: &Secret) -> Result<()> {
        self.entry()?
            .set_password(osk.expose())
            .map_err(keychain_err)
    }

    fn delete(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain_err(e)),
        }
    }
}

/// A store in memory, for tests and for hosts without a keychain that inject the key themselves.
#[derive(Debug, Default)]
pub struct MemoryOskStore {
    value: Mutex<Option<Secret>>,
}

impl MemoryOskStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that already holds `osk`.
    pub fn with(osk: Secret) -> Self {
        MemoryOskStore {
            value: Mutex::new(Some(osk)),
        }
    }
}

impl OskStore for MemoryOskStore {
    fn get(&self) -> Result<Option<Secret>> {
        Ok(self.value.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn set(&self, osk: &Secret) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(osk.clone());
        Ok(())
    }
    fn delete(&self) -> Result<()> {
        *self.value.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

/// Validates `osk` and stores it in `store`. The one entry point the clients use when the person types the key.
pub fn save_osk(store: &dyn OskStore, osk: &str) -> Result<()> {
    let osk = osk.trim();
    validate_osk(osk)?;
    store.set(&Secret::new(osk))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key-shaped string that is not the real key.
    fn fake_key() -> String {
        "k".repeat(32) + &"Z".repeat(32)
    }

    #[test]
    fn format_is_validated_and_errors_never_repeat_the_key() {
        validate_osk(&fake_key()).unwrap();
        let too_short = "secret-material-12345";
        let err = validate_osk(too_short).unwrap_err().to_string();
        assert!(err.contains("64") && err.contains("21"), "{err}");
        assert!(!err.contains(too_short), "{err}");
        let long = "x".repeat(65);
        assert!(validate_osk(&long).is_err());
        assert!(validate_osk("").is_err());
        let mut nonascii = fake_key();
        nonascii.replace_range(0..1, "é");
        assert!(validate_osk(&nonascii).is_err());
        let mut ctl = fake_key();
        ctl.replace_range(10..11, "\n");
        let err = validate_osk(&ctl).unwrap_err().to_string();
        assert!(err.contains("11"), "{err}");
        let mut comma = fake_key();
        comma.replace_range(5..6, ",");
        assert!(validate_osk(&comma).is_err());
        assert!(validate_osk(&" ".repeat(64)).is_err());
    }

    #[test]
    fn save_trims_validates_and_stores() {
        let store = MemoryOskStore::new();
        assert_eq!(store.get().unwrap(), None);
        assert!(save_osk(&store, "short").is_err());
        assert_eq!(store.get().unwrap(), None, "a bad key is not stored");
        save_osk(&store, &format!("  {}\n", fake_key())).unwrap();
        assert_eq!(store.get().unwrap().unwrap().expose(), fake_key());
        store.delete().unwrap();
        assert_eq!(store.get().unwrap(), None);
        store.delete().unwrap();
    }

    #[test]
    fn the_stores_never_print_the_key() {
        let store = MemoryOskStore::with(Secret::new(fake_key()));
        assert!(!format!("{store:?}").contains(&fake_key()));
    }

    /// The keychain store, against the `keyring` crate's in-memory mock credential builder (no real keychain is
    /// touched). This is the only test in this binary that creates a keychain entry.
    #[test]
    fn the_keychain_store_round_trips_through_a_mock_keychain() {
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let store = KeyringOskStore::new();
        assert_eq!(store.get().unwrap(), None);
        store.set(&Secret::new(fake_key())).unwrap();
        assert_eq!(store.get().unwrap().unwrap().expose(), fake_key());
        store.delete().unwrap();
        assert_eq!(store.get().unwrap(), None);
        store.delete().unwrap();
    }
}
