//! A key for tests and debug builds: it signs without asking anyone. Not in
//! an app people get.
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
