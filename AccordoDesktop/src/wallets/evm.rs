// SPDX-License-Identifier: GPL-3.0-or-later
//! EVM keys (Ethereum, Base, BSC…): `0x` + 64 hex, address checksummed (EIP-55) — what ethers'
//! `Wallet.createRandom()` / `new Wallet(key)` give, so a key moves between web and desktop as is.

use std::str::FromStr;

use alloy_primitives::hex;
use alloy_signer_local::{coins_bip39::English, MnemonicBuilder, PrivateKeySigner};
use zeroize::Zeroizing;

/// A fresh key: (address, private key). The key string is wiped when dropped.
pub fn generate() -> (String, Zeroizing<String>) {
    let signer = PrivateKeySigner::random();
    let key = Zeroizing::new(hex::encode_prefixed(signer.to_bytes()));
    (signer.address().to_checksum(None), key)
}

/// `0x`-prefixed or bare 64 hex characters, as the web accepts.
fn is_key(key: &str) -> bool {
    let hex = key.strip_prefix("0x").unwrap_or(key);
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The address of a pasted private key, if it is one.
pub fn address_of(key: &str) -> Option<String> {
    let key = key.trim();
    if !is_key(key) {
        return None;
    }
    let signer = PrivateKeySigner::from_str(key.strip_prefix("0x").unwrap_or(key)).ok()?;
    Some(signer.address().to_checksum(None))
}

/// The key as stored: always `0x`-prefixed (ethers keeps it that way).
pub fn normalize_key(key: &str) -> String {
    let key = key.trim();
    if key.starts_with("0x") { key.to_string() } else { format!("0x{key}") }
}

/// A signer from a stored key (for signing — cheques, invoices, transfers; next step).
#[allow(dead_code)]
pub fn signer(key: &str) -> Option<PrivateKeySigner> {
    let key = key.trim();
    PrivateKeySigner::from_str(key.strip_prefix("0x").unwrap_or(key)).ok()
}

#[allow(dead_code)]
pub fn is_address(address: &str) -> bool {
    let a = address.trim();
    a.len() == 42 && a.starts_with("0x") && a[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// The first `count` accounts of a BIP-39 phrase on the standard EVM path
/// (`m/44'/60'/0'/0/{i}`) — the same addresses ethers' `HDNodeWallet.fromPhrase` produces, so a
/// phrase typed here lands on the accounts the user already knows. The checksum is verified, so a
/// typo is an error instead of a different (empty) wallet.
pub fn from_phrase(phrase: &str, count: usize) -> Result<Vec<(String, Zeroizing<String>)>, String> {
    let phrase = phrase.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = phrase.split(' ').count();
    if !matches!(words, 12 | 15 | 18 | 21 | 24) {
        return Err(format!("A seed phrase has 12, 15, 18, 21 or 24 words — this one has {words}"));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let signer = MnemonicBuilder::<English>::try_from_phrase_nth(phrase.clone(), i as u32)
            .map_err(|_| "That seed phrase failed its checksum — check the words and the order".to_string())?;
        out.push((signer.address().to_checksum(None), Zeroizing::new(hex::encode_prefixed(signer.to_bytes()))));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_key_gives_known_address() {
        // Hardhat / Anvil account #0 — a well-known test key, never holding real funds.
        let key = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        assert_eq!(address_of(key).as_deref(), Some("0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"));
        assert_eq!(address_of(&key[2..]).as_deref(), Some("0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"));
        assert!(address_of("0x1234").is_none());
        assert!(address_of(&"0".repeat(64)).is_none()); // zero isn't a valid key
    }

    #[test]
    fn phrase_derives_known_accounts() {
        // Hardhat's default phrase: its account #0 is the well-known test key above, which is what
        // "the same words give the same address as MetaMask/ethers" means in practice.
        let phrase = "test test test test test test test test test test test junk";
        let out = from_phrase(phrase, 3).unwrap();
        assert_eq!(out[0].0, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        assert_eq!(address_of(&out[0].1).as_deref(), Some(out[0].0.as_str()));
        assert_ne!(out[0].0, out[1].0);
        assert_ne!(out[1].0, out[2].0);
        // A wrong word count and a broken checksum are errors, not a different wallet.
        assert!(from_phrase("test test", 1).is_err());
        assert!(from_phrase("test test test test test test test test test test test testy", 1).is_err());
    }

    #[test]
    fn generated_key_round_trips() {
        let (address, key) = generate();
        assert!(key.starts_with("0x") && key.len() == 66);
        assert_eq!(address_of(&key).as_deref(), Some(address.as_str()));
        assert!(is_address(&address));
    }
}
