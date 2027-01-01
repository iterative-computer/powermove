//! A key for tests and debug builds: it signs without asking anyone. Not in
//! an app people get.
#[cfg(not(debug_assertions))]
compile_error!("a pretend key says yes for a person: never in an app people get");
use super::{Key, NoKey};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Default)]
pub struct Pretend {
    pair: OnceLock<EcdsaKeyPair>,
    /// What the person says next.
    pub refuses: AtomicBool,
    /// How often they were asked.
    pub asked: AtomicUsize,
}
impl Pretend {
    /// The key kept in `file`, made there the first time: the same Mac at
    /// every launch, for a try-out with several of them.
    pub fn kept(file: &std::path::Path) -> std::io::Result<Self> {
        let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let bad = |e: &dyn std::fmt::Display| std::io::Error::other(e.to_string());
        let bytes = match std::fs::read(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let made = EcdsaKeyPair::generate_pkcs8(algorithm, &SystemRandom::new());
                let made = made.map_err(|e| bad(&e))?;
                std::fs::write(file, made.as_ref())?;
                made.as_ref().to_vec()
            }
            read => read?,
        };
        let pair = EcdsaKeyPair::from_pkcs8(algorithm, &bytes, &SystemRandom::new());
        Ok(Self {
            pair: OnceLock::from(pair.map_err(|e| bad(&e))?),
            ..Default::default()
        })
    }
    fn pair(&self) -> &EcdsaKeyPair {
        self.pair.get_or_init(|| {
            let (rng, algorithm) = (SystemRandom::new(), &ECDSA_P256_SHA256_FIXED_SIGNING);
            let made = EcdsaKeyPair::generate_pkcs8(algorithm, &rng).expect("a key");
            EcdsaKeyPair::from_pkcs8(algorithm, made.as_ref(), &rng).expect("the key just made")
        })
    }
}
impl Key for Pretend {
    fn public(&self) -> Result<[u8; 65], NoKey> {
        self.pair().public_key().as_ref().try_into().map_err(|_| NoKey::Unavailable)
    }
    fn exists(&self) -> bool {
        self.pair.get().is_some()
    }
    fn sign(&self, message: &[u8], _: &str) -> Result<[u8; 64], NoKey> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        if self.refuses.load(Ordering::Relaxed) {
            return Err(NoKey::Refused);
        }
        let signed = self.pair().sign(&SystemRandom::new(), message);
        let signed = signed.map_err(|_| NoKey::Unavailable)?;
        signed.as_ref().try_into().map_err(|_| NoKey::Unavailable)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_kept_key_is_the_same_next_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("key");
        let one = Pretend::kept(&file).unwrap();
        assert!(one.exists());
        assert_eq!(Pretend::kept(&file).unwrap().public(), one.public());
        assert_ne!(Pretend::default().public(), one.public());
    }
}
