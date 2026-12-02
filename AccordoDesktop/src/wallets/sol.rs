// SPDX-License-Identifier: GPL-3.0-or-later
//! Solana keys (ed25519): an address is the base58 of the 32-byte public key, and a private key is
//! the base58 of the 64-byte secret (seed ‖ public key) — what Phantom, Solflare and the Solana CLI
//! export. 32-byte base58 seeds are accepted too, as is 64-char hex.
//!
//! Only keys live here: storing, importing and showing a Solana wallet. Signing a Solana
//! transaction needs the RPC side (blockhash, message layout, ed25519 signatures) and is not in
//! this module yet — nothing here pretends to send.

use ed25519_dalek::{SigningKey, VerifyingKey};
use zeroize::Zeroizing;

/// A fresh key: (address, secret). The secret is the 64-byte form, base58, and is wiped on drop.
pub fn generate() -> (String, Zeroizing<String>) {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut()).expect("the OS random source");
    let signing = SigningKey::from_bytes(&seed);
    (address_of_signing(&signing), Zeroizing::new(secret_of_signing(&signing)))
}

/// The address a pasted Solana key belongs to, if it is one.
pub fn address_of(key: &str) -> Option<String> {
    signing(key).map(|s| address_of_signing(&s))
}

/// A stored key in its canonical form: base58 of the 64-byte secret, as Phantom writes it.
pub fn normalize_key(key: &str) -> String {
    match signing(key) {
        Some(s) => secret_of_signing(&s),
        None => key.trim().to_string(),
    }
}

/// 32 bytes of seed, 64 bytes of secret, or 64 hex characters — the shapes wallets hand out.
fn seed_of(key: &str) -> Option<[u8; 32]> {
    let text = key.trim();
    if text.is_empty() {
        return None;
    }
    let hex = text.strip_prefix("0x").unwrap_or(text);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
        }
        return Some(out);
    }
    let bytes = bs58::decode(text).into_vec().ok()?;
    match bytes.len() {
        32 => bytes.try_into().ok(),
        64 => {
            // seed ‖ public key: the half that follows must be that seed's own key, or it isn't one.
            let seed: [u8; 32] = bytes[..32].try_into().ok()?;
            let signing = SigningKey::from_bytes(&seed);
            (signing.verifying_key().as_bytes()[..] == bytes[32..]).then_some(seed)
        }
        _ => None,
    }
}

/// The signing key behind a pasted string.
pub fn signing(key: &str) -> Option<SigningKey> {
    seed_of(key).map(|seed| SigningKey::from_bytes(&seed))
}

fn address_of_signing(signing: &SigningKey) -> String {
    bs58::encode(signing.verifying_key().as_bytes()).into_string()
}

fn secret_of_signing(signing: &SigningKey) -> String {
    let mut secret = Zeroizing::new([0u8; 64]);
    secret[..32].copy_from_slice(&signing.to_bytes());
    secret[32..].copy_from_slice(signing.verifying_key().as_bytes());
    bs58::encode(secret.as_ref()).into_string()
}

/// Is this a Solana address (base58, 32 bytes decoded)? Part of the module's API and pinned by the
/// tests; nothing in the UI needs it yet.
#[allow(dead_code)]
pub fn is_address(address: &str) -> bool {
    bs58::decode(address.trim()).into_vec().map(|b| b.len() == 32).unwrap_or(false)
}

/// A verifying key for a stored secret, for the day signing lands.
#[allow(dead_code)]
pub fn verifier(key: &str) -> Option<VerifyingKey> {
    signing(key).map(|s| s.verifying_key())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_key_round_trips() {
        let (address, key) = generate();
        assert_eq!(address_of(&key).as_deref(), Some(address.as_str()));
        assert!(is_address(&address));
        assert_eq!(normalize_key(&key), key.to_string());
        // 64 bytes base58 ≈ 87-88 characters.
        assert!(key.len() >= 86 && key.len() <= 90, "len {}", key.len());
    }

    /// The derivation itself, cross-checked against OpenSSL (not against ourselves): the ed25519
    /// public key for 32×0x07 is ea4a6c63…d22c, and its base58 is this address.
    #[test]
    fn derivation_matches_openssl() {
        let seed = [7u8; 32];
        let address = address_of(&bs58::encode(seed).into_string()).unwrap();
        assert_eq!(address, "GmaDrppBC7P5ARKV8g3djiwP89vz1jLK23V2GBjuAEGB");
    }

    /// A 32-byte base58 seed, a 64-byte secret and their hex all point at one address.
    #[test]
    fn every_shape_of_stored_key_gives_one_address() {
        let mut seed = [7u8; 32];
        let signing = SigningKey::from_bytes(&seed);
        let address = address_of_signing(&signing);
        let secret = secret_of_signing(&signing);

        assert_eq!(address_of(&secret).as_deref(), Some(address.as_str()));
        assert_eq!(address_of(&bs58::encode(seed).into_string()).as_deref(), Some(address.as_str()));
        let hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(address_of(&hex).as_deref(), Some(address.as_str()));
        assert_eq!(address_of(&format!("0x{hex}")).as_deref(), Some(address.as_str()));
        seed[0] ^= 1;
        assert_ne!(address_of(&bs58::encode(seed).into_string()), Some(address));
    }

    /// A 64-byte blob whose second half isn't the first half's public key is not a key.
    #[test]
    fn a_broken_secret_is_refused() {
        let mut wrong = [9u8; 64];
        wrong[32..].fill(0);
        assert!(address_of(&bs58::encode(&wrong).into_string()).is_none());
        assert!(address_of("not a key").is_none());
        assert!(address_of("").is_none());
    }
}
