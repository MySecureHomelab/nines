//! Chiffrement des secrets au repos (config des canaux) : AES-256-GCM, clé dérivée de SECRET_KEY.
use std::{env, sync::OnceLock};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::Aead,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

static CIPHER: OnceLock<Aes256Gcm> = OnceLock::new();
static SIGN_KEY: OnceLock<[u8; 32]> = OnceLock::new();

/// À appeler au démarrage : refuse de démarrer sans clé solide.
pub fn init() -> Result<(), String> {
    let key = env::var("SECRET_KEY")
        .map_err(|_| "SECRET_KEY must be set (generate one with `openssl rand -hex 32`)")?;
    if key.len() < 32 {
        return Err("SECRET_KEY must be at least 32 characters".into());
    }
    let digest = Sha256::digest(key.as_bytes());
    let _ = CIPHER.set(Aes256Gcm::new_from_slice(&digest).expect("32-byte key"));
    // Clé de signature distincte de la clé de chiffrement.
    let _ = SIGN_KEY.set(Sha256::digest(format!("nines-sign:{key}").as_bytes()).into());
    Ok(())
}

fn cipher() -> &'static Aes256Gcm {
    CIPHER.get().expect("crypto::init not called")
}

/// Sortie : base64(nonce 12 octets || ciphertext+tag).
pub fn encrypt(plain: &str) -> String {
    let mut n = [0u8; 12];
    getrandom::fill(&mut n).expect("os rng");
    let nonce = Nonce::from(n);
    let ct = cipher()
        .encrypt(&nonce, plain.as_bytes())
        .expect("aes-gcm encrypt");
    let mut out = nonce.to_vec();
    out.extend(ct);
    STANDARD.encode(out)
}

pub fn decrypt(blob: &str) -> Option<String> {
    let raw = STANDARD.decode(blob).ok()?;
    if raw.len() < 12 {
        return None;
    }
    let (nonce, ct) = raw.split_at(12);
    let plain = cipher().decrypt(&Nonce::try_from(nonce).ok()?, ct).ok()?;
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip_and_tamper() {
        // SAFETY: test mono-thread, la variable n'est lue que par init().
        unsafe { std::env::set_var("SECRET_KEY", "test-key-test-key-test-key-test-key") };
        super::init().unwrap();
        let blob = super::encrypt(r#"{"token":"s3cret"}"#);
        assert_eq!(
            super::decrypt(&blob).as_deref(),
            Some(r#"{"token":"s3cret"}"#)
        );
        assert_ne!(
            super::encrypt("x"),
            super::encrypt("x"),
            "nonce must be random"
        );
        let mut bad =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &blob).unwrap();
        *bad.last_mut().unwrap() ^= 1;
        let bad = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bad);
        assert_eq!(
            super::decrypt(&bad),
            None,
            "tampered ciphertext must be rejected"
        );
    }
}

/// Signature HMAC-SHA256 tronquée (128 bits, hex) : liens de confirmation et de désinscription.
pub fn sign(data: &str) -> String {
    use hmac::{Hmac, KeyInit as _, Mac};
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGN_KEY.get().expect("crypto::init not called")).expect("hmac key");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes()[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Comparaison en temps constant d'une signature reçue.
pub fn verify(data: &str, sig: &str) -> bool {
    let expected = sign(data);
    expected.len() == sig.len() && expected.bytes().zip(sig.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}
