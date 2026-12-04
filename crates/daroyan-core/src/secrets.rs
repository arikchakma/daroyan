use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};

use crate::error::{ApiError, Error, ErrorName, Result};

const PREFIX: &str = "v1:";

static KEY: OnceLock<LessSafeKey> = OnceLock::new();

pub fn set_secret_key(secret: &str) {
    let digest = Sha256::digest(secret.as_bytes());
    let key =
        UnboundKey::new(&AES_256_GCM, &digest).expect("a SHA-256 digest is 32 bytes");
    KEY.set(LessSafeKey::new(key)).ok();
}

pub fn has_secret_key() -> bool {
    KEY.get().is_some()
}

pub fn is_sealed(value: &str) -> bool {
    value.starts_with(PREFIX)
}

fn missing_key() -> Error {
    Error::new(
        ErrorName::ValidationError,
        "Set SECRET_KEY on the API to store headers, auth and other secrets",
    )
}

pub fn seal(plain: &str) -> Result<String> {
    let key = KEY.get().ok_or_else(missing_key)?;
    let mut nonce = [0_u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Error::from(ApiError::unknown()))?;

    let mut data = plain.as_bytes().to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut data,
    )
    .map_err(|_| Error::from(ApiError::unknown()))?;

    Ok(format!("{PREFIX}{}", STANDARD.encode([nonce.as_slice(), &data].concat())))
}

pub fn open(sealed: &str) -> Result<String> {
    let key = KEY.get().ok_or_else(missing_key)?;
    let unreadable = || {
        Error::new(
            ErrorName::ValidationError,
            "Could not decrypt a stored secret. Check that SECRET_KEY has not changed",
        )
    };
    let bytes = sealed
        .strip_prefix(PREFIX)
        .and_then(|encoded| STANDARD.decode(encoded).ok())
        .filter(|bytes| bytes.len() > NONCE_LEN)
        .ok_or_else(unreadable)?;

    let (nonce, data) = bytes.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| unreadable())?;
    let mut data = data.to_vec();
    let plain = key
        .open_in_place(nonce, Aad::empty(), &mut data)
        .map_err(|_| unreadable())?;

    String::from_utf8(plain.to_vec()).map_err(|_| unreadable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_opens() {
        set_secret_key("a test key that is long enough to use");

        let sealed = seal("Bearer abc").unwrap();
        assert!(is_sealed(&sealed));
        assert_ne!(seal("Bearer abc").unwrap(), sealed);
        assert_eq!(open(&sealed).unwrap(), "Bearer abc");

        let tampered: String = sealed
            .chars()
            .enumerate()
            .map(|(index, char)| match (index, char) {
                (10, 'A') => 'B',
                (10, _) => 'A',
                _ => char,
            })
            .collect();
        assert!(open(&tampered).is_err());
        assert!(open("plain").is_err());
    }
}
