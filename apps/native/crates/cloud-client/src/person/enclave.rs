//! The account's key in this Mac's Secure Enclave.
//!
//! It is kept in the profile (`cloud/person/`, readable by its owner only),
//! not in the Keychain: a Keychain item belongs to the app's signature, so
//! every rebuilt or differently signed copy would have macOS ask for the
//! login password. The file is the key wrapped by the Enclave: no other Mac
//! can read it, and this one signs with it only after Touch ID or the
//! password.
use super::{Key, NoKey};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs,
    io::Write as _,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::Mutex,
};

unsafe extern "C" {
    fn pm_enclave_make(asks: bool, wrapped: *mut u8, capacity: usize, length: *mut usize, point: *mut u8) -> i32;
    fn pm_enclave_public(wrapped: *const u8, length: usize, point: *mut u8) -> i32;
    fn pm_enclave_sign(
        asks: bool,
        wrapped: *const u8,
        length: usize,
        message: *const u8,
        message_length: usize,
        reason: *const std::ffi::c_char,
        signature: *mut u8,
    ) -> i32;
}

/// `account`'s key, in `<profile>/cloud/person/`, or the one this Mac signs
/// its Library with, in `cloud/library/`.
pub struct Enclave {
    file: PathBuf,
    asks: bool,
    /// Two asks at once make one key.
    making: Mutex<()>,
}
impl Enclave {
    pub fn new(profile: &Path, account: &str) -> Self {
        Self::kept(&profile.join("cloud/person"), account, true)
    }
    /// One that signs without asking: it says which Mac this is, never that a
    /// person agreed ([`crate::library::ThisMac`]).
    pub fn quiet(profile: &Path, account: &str) -> Self {
        Self::kept(&profile.join("cloud/library"), account, false)
    }
    fn kept(folder: &Path, account: &str, asks: bool) -> Self {
        let name: String = Sha256::digest(account).iter().map(|b| format!("{b:02x}")).collect();
        Self {
            file: folder.join(name),
            asks,
            making: Mutex::new(()),
        }
    }
    fn wrapped(&self) -> Option<Vec<u8>> {
        fs::read(&self.file).ok()
    }
    /// What the Enclave answered. A key it can't use goes, so the next ask
    /// makes one it can.
    fn answer(&self, code: i32) -> Result<(), NoKey> {
        match code {
            0 => Ok(()),
            1 => Err(NoKey::Refused),
            3 => {
                let _ = fs::remove_file(&self.file);
                Err(NoKey::Gone)
            }
            _ => Err(NoKey::Unavailable),
        }
    }
    fn make(&self) -> Result<[u8; 65], NoKey> {
        let (mut wrapped, mut length, mut point) = (vec![0u8; 4096], 0usize, [0u8; 65]);
        // SAFETY: both buffers are as long as they say.
        self.answer(unsafe {
            pm_enclave_make(self.asks, wrapped.as_mut_ptr(), wrapped.len(), &mut length, point.as_mut_ptr())
        })?;
        wrapped.truncate(length);
        self.keep(&wrapped).map_err(|e| {
            eprintln!("[cloud] this Mac's key couldn't be kept: {e}");
            NoKey::Unavailable
        })?;
        Ok(point)
    }
    fn keep(&self, wrapped: &[u8]) -> std::io::Result<()> {
        let folder = self.file.parent().unwrap_or(Path::new("."));
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        let writing = self.file.with_extension("writing");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&writing)?;
        file.write_all(wrapped)?;
        file.sync_all()?;
        fs::rename(&writing, &self.file)
    }
}
impl Key for Enclave {
    fn exists(&self) -> bool {
        self.file.is_file()
    }
    fn public(&self) -> Result<[u8; 65], NoKey> {
        let _making = self.making.lock().unwrap_or_else(|e| e.into_inner());
        let Some(wrapped) = self.wrapped() else {
            return self.make();
        };
        let mut point = [0u8; 65];
        // SAFETY: the lengths are the buffers'.
        self.answer(unsafe {
            pm_enclave_public(wrapped.as_ptr(), wrapped.len(), point.as_mut_ptr())
        })?;
        Ok(point)
    }
    fn sign(&self, message: &[u8], reason: &str) -> Result<[u8; 64], NoKey> {
        let wrapped = self.wrapped().ok_or(NoKey::Gone)?;
        let reason = CString::new(reason.replace('\0', "")).unwrap_or_default();
        let mut signature = [0u8; 64];
        // SAFETY: the lengths are the buffers', and the reason ends in a NUL.
        self.answer(unsafe {
            pm_enclave_sign(
                self.asks,
                wrapped.as_ptr(),
                wrapped.len(),
                message.as_ptr(),
                message.len(),
                reason.as_ptr(),
                signature.as_mut_ptr(),
            )
        })?;
        Ok(signature)
    }
}
