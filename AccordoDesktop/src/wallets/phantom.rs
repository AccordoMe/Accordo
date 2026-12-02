// SPDX-License-Identifier: GPL-3.0-or-later
//! Phantom's vault, read straight out of its storage: two layers, both NaCl secretbox.
//!
//! The password opens `.phantom-labs.encryption.encryptionKey` into a **master key**; those raw bytes
//! (not the password string) then open every `.phantom-labs.vault.privateKey.<id>`. Each blob carries
//! its own `salt`, `nonce` and `kdf`:
//!
//! - `kdf: "scrypt"` → N=4096, r=8, p=1 — the `iterations` field is a leftover from the old `pbkdf2`
//!   variant and is ignored; older vaults really are `pbkdf2` at 10 000 rounds.
//! - The ciphertext is laid out **IETF (tag last)** in current builds and MAC-first in older ones, so
//!   both orders are tried.
//! - A decrypted entry is `{chainType, privateKey: {data: [64 numbers], type}}`; the numbers are the
//!   ed25519 secret (Solana) or a 32-byte secp256k1 key (EVM).

use serde_json::Value;

/// Where the pieces live.
pub const MASTER: &str = ".phantom-labs.encryption.encryptionKey";
pub const KEY_PREFIX: &str = ".phantom-labs.vault.privateKey.";
pub const SEED_PREFIX: &str = ".phantom-labs.vault.seed.";
/// The user's own labels for those keys, keyed by the same identifier.
pub const METADATA: &str = ".phantom-labs.account.accountMetadata";

/// scrypt presets, the one Phantom uses first.
const SCRYPT: &[(u64, u32, u32)] = &[(4096, 8, 1), (16384, 8, 1), (1024, 8, 1), (32768, 8, 1)];
const PBKDF2_FALLBACKS: &[u32] = &[10_000, 600_000];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Layout {
    /// NaCl: the 16-byte MAC comes first.
    MacFirst,
    /// IETF AEAD: the tag comes last. What current Phantom writes.
    TagLast,
}

#[derive(Clone, Copy)]
enum Kdf {
    Scrypt((u64, u32, u32)),
    Pbkdf2(u32),
}

/// The vault as found in storage: the master blob and every key blob under it.
#[derive(Clone, Debug)]
pub struct Vault {
    pub master: Value,
    /// (identifier, name) — what the person called each account.
    pub names: Vec<(String, String)>,
    pub keys: Vec<(String, Value)>,
    pub seeds: Vec<(String, Value)>,
    /// What the first blob says it used, for the settings line.
    pub kdf: String,
    pub iterations: u32,
}

impl Vault {
    /// "scrypt N=4096 · XSalsa20-Poly1305" — what the modal shows instead of the AES chips.
    pub fn settings(&self) -> String {
        let kdf = if self.kdf.eq_ignore_ascii_case("scrypt") { "scrypt N=4096, r=8, p=1".to_string() } else { format!("PBKDF2-SHA256 {} rounds", self.iterations) };
        format!("{kdf} · XSalsa20-Poly1305")
    }

    pub fn count(&self) -> usize {
        self.keys.len() + self.seeds.len()
    }
}

/// Finds Phantom's vault among the storage entries, if this is a Phantom profile at all.
pub fn find(entries: &[(String, Value)]) -> Option<Vault> {
    let master = entries.iter().find(|(k, _)| k == MASTER).map(|(_, v)| v.clone())?;
    let keys = entries.iter().filter(|(k, _)| k.starts_with(KEY_PREFIX)).cloned().collect();
    let seeds = entries.iter().filter(|(k, _)| k.starts_with(SEED_PREFIX)).cloned().collect();
    let names: Vec<(String, String)> = entries
        .iter()
        .find(|(k, _)| k == METADATA)
        .and_then(|(_, v)| v.get("accounts"))
        .and_then(Value::as_object)
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(|(id, account)| {
                    account.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(|n| (id.clone(), n.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let (kdf, iterations) = block(&master).map(|b| (text_of(b, "kdf").unwrap_or_else(|| "pbkdf2".into()), number_of(b, "iterations").unwrap_or(10_000))).unwrap_or(("pbkdf2".into(), 10_000));
    Some(Vault { master, names, keys, seeds, kdf, iterations })
}

/// Opens the vault: (address, key as Accordo stores it) for every account it holds.
pub fn open(vault: &Vault, password: &str) -> Result<Vec<(String, String, Option<String>)>, String> {
    if password.is_empty() {
        return Err("Enter Phantom's password".to_string());
    }
    let master = open_layer(&vault.master, password.as_bytes()).map_err(|_| "Phantom's password didn't open the vault".to_string())?;

    let mut out: Vec<(String, String, Option<String>)> = Vec::new();
    let mut unreadable = 0usize;
    for (key_id, blob) in &vault.keys {
        let opened = open_layer(blob, master.as_ref()).ok();
        match opened.as_ref().and_then(|plain| interpret(plain.as_slice())) {
            Some((address, key)) => {
                if !out.iter().any(|(a, _, _)| *a == address) {
                    let id = key_id.strip_prefix(KEY_PREFIX).unwrap_or(key_id);
                    let name = vault.names.iter().find(|(n, _)| n == id).map(|(_, name)| name.clone());
                    out.push((address, key, name));
                }
            }
            None => {
                tracing::debug!(target: "phantom", "unreadable key entry {key_id}");
                unreadable += 1;
            }
        }
    }
    if out.is_empty() {
        return Err(format!("Phantom's vault opened, but no key could be read ({unreadable} entry(ies) unrecognised)"));
    }
    Ok(out)
}

/// The blob inside an entry, plus its sealing parameters.
fn block(entry: &Value) -> Option<&Value> {
    entry.get("encryptedKey").or_else(|| entry.get("content")).or(Some(entry))
}

fn text_of(block: &Value, name: &str) -> Option<String> {
    block.get(name).and_then(Value::as_str).map(str::to_string)
}

fn number_of(block: &Value, name: &str) -> Option<u32> {
    block.get(name).and_then(Value::as_u64).map(|n| n as u32)
}

/// Opens one layer, trying both KDFs, both layouts and the shapes a password can take.
fn open_layer(entry: &Value, password: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    let block = block(entry).ok_or("no blob")?;
    let encrypted = decode(&text_of(block, "encrypted").ok_or("no 'encrypted'")?)?;
    let nonce = decode(&text_of(block, "nonce").ok_or("no 'nonce'")?)?;
    let salt = decode(&text_of(block, "salt").ok_or("no 'salt'")?)?;
    let kdf = text_of(block, "kdf").unwrap_or_else(|| "pbkdf2".into());
    let iterations = number_of(block, "iterations").unwrap_or(10_000);

    let mut kdfs: Vec<Kdf> = Vec::new();
    if kdf.eq_ignore_ascii_case("scrypt") {
        kdfs.extend(SCRYPT.iter().map(|p| Kdf::Scrypt(*p)));
    }
    kdfs.extend(std::iter::once(iterations).chain(PBKDF2_FALLBACKS.iter().copied()).filter(|r| *r > 0).map(Kdf::Pbkdf2));

    for candidate in password_variants(password) {
        for kdf in &kdfs {
            for layout in [Layout::TagLast, Layout::MacFirst] {
                if let Some(plain) = decrypt(&encrypted, &nonce, &salt, &candidate, *kdf, layout) {
                    return Ok(zeroize::Zeroizing::new(plain));
                }
            }
        }
    }
    Err("no combination opened the blob".to_string())
}

fn decrypt(cipher: &[u8], nonce: &[u8], salt: &[u8], password: &[u8], kdf: Kdf, layout: Layout) -> Option<Vec<u8>> {
    use xsalsa20poly1305::aead::{Aead, KeyInit};
    if cipher.len() < 16 || nonce.len() != 24 {
        return None;
    }
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    match kdf {
        Kdf::Pbkdf2(rounds) => pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, salt, rounds, key.as_mut()),
        Kdf::Scrypt((n, r, p)) => {
            let params = scrypt::Params::new((n as f64).log2() as u8, r, p, 32).ok()?;
            scrypt::scrypt(password, salt, &params, key.as_mut()).ok()?;
        }
    }
    let mut ietf = Vec::with_capacity(cipher.len());
    match layout {
        Layout::MacFirst => {
            let (tag, body) = cipher.split_at(16);
            ietf.extend_from_slice(body);
            ietf.extend_from_slice(tag);
        }
        Layout::TagLast => ietf.extend_from_slice(cipher),
    }
    let key: [u8; 32] = key.as_ref().try_into().ok()?;
    let nonce: [u8; 24] = nonce.try_into().ok()?;
    xsalsa20poly1305::XSalsa20Poly1305::new(&xsalsa20poly1305::Key::from(key))
        .decrypt(&xsalsa20poly1305::Nonce::from(nonce), ietf.as_ref())
        .ok()
}

/// As typed, NFKD-normalised, and SHA-256 of it — some builds hash the password first.
fn password_variants(password: &[u8]) -> Vec<Vec<u8>> {
    use sha2::Digest;
    let text = String::from_utf8_lossy(password).to_string();
    let mut out = vec![password.to_vec()];
    use unicode_normalization::UnicodeNormalization;
    let nfkd: String = text.nfkd().collect();
    if nfkd.as_bytes() != password {
        out.push(nfkd.into_bytes());
    }
    out.push(sha2::Sha256::digest(password).to_vec());
    out
}

/// Phantom writes base58; base64 is accepted in case a build changes its mind.
fn decode(text: &str) -> Result<Vec<u8>, String> {
    bs58::decode(text).into_vec().or_else(|_| base64_text(text)).map_err(|_| "a field is neither base58 nor base64".to_string())
}

fn base64_text(text: &str) -> Result<Vec<u8>, ()> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| ())
}

/// A decrypted entry → (address, key as Accordo stores it).
fn interpret(plain: &[u8]) -> Option<(String, String)> {
    if let Ok(json) = serde_json::from_slice::<Value>(plain) {
        let inner = json.get("privateKey").cloned().unwrap_or(Value::Null);
        if let Some(bytes) = bytes_of(&inner) {
            return from_raw(&bytes);
        }
    }
    from_raw(plain)
}

/// `{data: [64 numbers], type}` (current) or `{bytes: "<text>", encoding}` (older) or a bare string.
fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    if let Value::String(text) = value {
        return decode(text).ok();
    }
    let node = value.get("data").or_else(|| value.get("bytes"))?;
    match node {
        Value::Array(items) => items.iter().map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok())).collect(),
        Value::String(text) => decode(text).ok(),
        _ => None,
    }
}

/// Solana's 64-byte secret, an ed25519 seed, or a 32-byte secp256k1 key.
fn from_raw(bytes: &[u8]) -> Option<(String, String)> {
    match bytes.len() {
        32 => {
            if let Some(address) = crate::wallets::evm::address_of(&crate::wallets::evm::normalize_key(&hex(bytes))) {
                return Some((address, format!("0x{}", hex(bytes))));
            }
            let address = crate::wallets::sol::address_of(&bs58::encode(bytes).into_string())?;
            Some((address, crate::wallets::sol::normalize_key(&bs58::encode(bytes).into_string())))
        }
        64 => {
            let sealed = bs58::encode(bytes).into_string();
            let address = crate::wallets::sol::address_of(&sealed)?;
            Some((address, crate::wallets::sol::normalize_key(&sealed)))
        }
        _ => None,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use xsalsa20poly1305::aead::{Aead, KeyInit};

    /// Seals a payload the way Phantom does, then opens it through the same path the app uses.
    fn seal(plain: &[u8], password: &[u8], kdf: Kdf, layout: Layout, salt: &[u8], nonce: &[u8]) -> Value {
        let mut key = [0u8; 32];
        match kdf {
            Kdf::Pbkdf2(rounds) => pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, salt, rounds, &mut key),
            Kdf::Scrypt((n, r, p)) => scrypt::scrypt(password, salt, &scrypt::Params::new((n as f64).log2() as u8, r, p, 32).unwrap(), &mut key).unwrap(),
        }
        let nonce_arr: [u8; 24] = nonce.try_into().unwrap();
        let cipher = xsalsa20poly1305::XSalsa20Poly1305::new(&xsalsa20poly1305::Key::from(key))
            .encrypt(&xsalsa20poly1305::Nonce::from(nonce_arr), plain)
            .unwrap();
        let bytes = match layout {
            Layout::TagLast => cipher,
            Layout::MacFirst => {
                let (body, tag) = cipher.split_at(cipher.len() - 16);
                [tag, body].concat()
            }
        };
        json!({ "content": {
            "encrypted": bs58::encode(bytes).into_string(),
            "nonce": bs58::encode(nonce).into_string(),
            "salt": bs58::encode(salt).into_string(),
            "kdf": if matches!(kdf, Kdf::Scrypt(_)) { "scrypt" } else { "pbkdf2" },
            "iterations": 10_000u32,
            "digest": "sha256",
        }})
    }

    #[test]
    fn a_phantom_vault_opens_and_yields_solana_keys() {
        let salt = [5u8; 16];
        let nonce = [6u8; 24];
        let seed = [9u8; 32];
        let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
        let mut secret = [0u8; 64];
        secret[..32].copy_from_slice(&seed);
        secret[32..].copy_from_slice(signing.verifying_key().as_bytes());
        let payload = json!({ "chainType": "solana", "privateKey": { "data": secret.to_vec(), "type": "solana" } }).to_string();

        let master_plain = [3u8; 32];
        let master_blob = seal(&master_plain, b"passphrase", Kdf::Scrypt((4096, 8, 1)), Layout::TagLast, &salt, &nonce);
        let key_blob = seal(payload.as_bytes(), &master_plain, Kdf::Scrypt((4096, 8, 1)), Layout::TagLast, &salt, &nonce);

        let vault = Vault {
            master: json!({ "encryptedKey": master_blob["content"].clone() }),
            keys: vec![("k1".into(), key_blob)],
            names: vec![("k1".into(), "My Wallet".to_string())],
            seeds: Vec::new(),
            kdf: "scrypt".into(),
            iterations: 10_000,
        };
        let accounts = open(&vault, "passphrase").unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].2.as_deref(), Some("My Wallet"));
        assert_eq!(accounts[0].0, crate::wallets::sol::address_of(&bs58::encode(secret).into_string()).unwrap());
        assert!(open(&vault, "wrong").is_err());
    }

    /// The old layout (MAC first) opens too, and a 32-byte payload is read as an EVM key.
    #[test]
    fn the_older_layout_and_an_evm_key() {
        let salt = [1u8; 16];
        let nonce = [2u8; 24];
        let evm = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        let mut bytes = vec![0u8; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&evm[i * 2..i * 2 + 2], 16).unwrap();
        }
        let master_plain = [4u8; 32];
        let master_blob = seal(&master_plain, b"pw", Kdf::Pbkdf2(10_000), Layout::MacFirst, &salt, &nonce);
        let key_blob = seal(&bytes, &master_plain, Kdf::Pbkdf2(10_000), Layout::MacFirst, &salt, &nonce);
        let vault = Vault {
            master: json!({ "encryptedKey": master_blob["content"].clone() }),
            keys: vec![("k".into(), key_blob)],
            names: Vec::new(),
            seeds: Vec::new(),
            kdf: "pbkdf2".into(),
            iterations: 10_000,
        };
        let accounts = open(&vault, "pw").unwrap();
        assert_eq!(accounts[0].0, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
    }
}
