// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading a browser wallet's vault out of a folder on this machine, and opening it with a
//! password: MetaMask and Rabby (PBKDF2-HMAC-SHA256 → AES-256-GCM), the two whose vault layout and
//! KDF are the same. Phantom uses scrypt + NaCl secretbox and is refused by name.
//!
//! Everything here is local: the folder is one the person picked, the database is read from a copy
//! (the browser holds a LOCK on the original), the password never leaves this process and is not
//! logged. The result is the same shape the export script writes, so both doors end in the same
//! preview list.

use std::path::{Path, PathBuf};

use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aead::Aead;
use aes_gcm::{aes::{Aes128, Aes192, Aes256}, AesGcm, KeyInit};
use base64::Engine;
use rusty_leveldb::{LdbIterator, Options as DbOptions, DB};
use serde_json::Value;
use sha2::{Sha256, Sha512};
use zeroize::Zeroizing;

/// The wallets whose vault this module reads: (name, extension id, storage key).
const WALLETS: &[(&str, &str, &str)] = &[
    ("MetaMask", "nkbihfbeogaeaoehlefnkodbefgpgknn", "KeyringController"),
    ("Rabby", "acmacodkjbdgmoleebolmdjonilkdbch", "keyringState"),
];

/// Password managers keep their storage on the same shelf. Their files must never be read by this
/// module: they hold every saved login, and reading them is the definition of a stealer.
const NOT_WALLETS: &[(&str, &str)] = &[
    ("nngceckbapebfimnlniiiahkandclblb", "Bitwarden"),
    ("hdokiejnpimakedhajhdlcegeplioahd", "LastPass"),
    ("aeblfdkhhhdcdjpifhhbdiojplfjncoa", "1Password"),
];

/// What the KDF's HMAC hashes with: both wallets use SHA-256; SHA-512 is here for odd vaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hash {
    #[default]
    Sha256,
    Sha512,
}

/// The block cipher: PBKDF2 derives a 32/24/16-byte key; the tag is 16 bytes either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cipher {
    #[default]
    Aes256,
    Aes192,
    Aes128,
}

impl Cipher {
    /// How many bytes PBKDF2 has to produce for this cipher.
    pub fn key_len(self) -> usize {
        match self {
            Cipher::Aes256 => 32,
            Cipher::Aes192 => 24,
            Cipher::Aes128 => 16,
        }
    }
}

/// Everything the "detailed settings" row can change before Check.
#[derive(Debug, Clone, Copy)]
pub struct Unseal {
    pub hash: Hash,
    pub cipher: Cipher,
    pub iterations: u32,
}

/// The sealed vault as it sits in the wallet's storage: all base64, plus how it was sealed.
#[derive(Debug, Clone)]
pub struct Vault {
    pub data: String,
    pub iv: String,
    pub salt: String,
    pub iterations: u32,
    pub algorithm: String,
}

impl Vault {
    /// The sealed bytes' size, for the summary line (the plaintext is a few times smaller).
    pub fn bytes(&self) -> usize {
        decoded(&self.data)
    }

    pub fn salt_bytes(&self) -> usize {
        decoded(&self.salt)
    }

    pub fn iv_bytes(&self) -> usize {
        decoded(&self.iv)
    }
}

/// Base64's decoded size: 3 bytes per 4 characters, minus what the padding stands for.
fn decoded(text: &str) -> usize {
    let pad = text.chars().rev().take_while(|c| *c == '=').count();
    (text.len().saturating_sub(pad)) * 3 / 4
}

/// A vault found in a folder, with what it turned out to be. Exactly one of the two is set:
/// `passworder` for MetaMask/Rabby (PBKDF2 + AES-GCM), `phantom` for Phantom (scrypt + secretbox,
/// two layers).
#[derive(Debug, Clone)]
pub struct Detected {
    pub wallet: &'static str,
    pub folder: PathBuf,
    pub passworder: Option<Vault>,
    pub phantom: Option<crate::wallets::phantom::Vault>,
    /// Lowercase address → the name the person gave it (MetaMask/Rabby keep these beside the vault).
    pub names: Vec<(String, String)>,
}

impl Detected {
    /// A one-line summary for the modal's card.
    pub fn summary(&self) -> String {
        match (&self.passworder, &self.phantom) {
            (_, Some(p)) => format!("{} · {} key(s)", p.settings(), p.count()),
            (Some(v), None) => format!("{} B · salt {} B · iv {} B", v.bytes(), v.salt_bytes(), v.iv_bytes()),
            _ => String::new(),
        }
    }
}

/// One account the vault opened to.
#[derive(Debug, Clone)]
pub struct Account {
    pub address: String,
    pub key: Zeroizing<String>,
    /// The label the person gave this account in the other wallet, when it had one.
    pub name: Option<String>,
}

/// Finds the wallet's storage under `folder` — the browser profile, its `Local Extension
/// Settings`, or the wallet's own folder — and pulls the sealed vault out of it.
pub fn detect(folder: &Path) -> Result<Detected, String> {
    let name = folder.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if let Some((_, wallet)) = NOT_WALLETS.iter().find(|(id, _)| *id == name) {
        return Err(format!("That folder belongs to {wallet} — a password manager, not a wallet. Accordo never reads password-manager storage; point it at MetaMask (nkbihfbeogaeaoehlefnkodbefgpgknn), Rabby or Phantom instead."));
    }
    let dirs = storage_dirs(folder);
    if dirs.is_empty() {
        return Err("No MetaMask or Rabby storage in this folder. If Accordo runs as a snap, its sandbox hides dot-folders like ~/.config — export with the script in a terminal and use \"Choose file…\", or run the unpackaged build.".to_string());
    }
    let mut last = String::new();
    for dir in dirs {
        match read_detected(&dir) {
            Ok(detected) => return Ok(detected),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The candidate LevelDB folders for a picked path.
fn storage_dirs(path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if path.join("CURRENT").is_file() {
        dirs.push(path.to_path_buf());
    }
    // The wallet's folder can sit straight inside the picked one — including when the picked
    // folder *is* `Local Extension Settings`, which the profile-shaped lookups below don't cover.
    for (_, id, _) in WALLETS {
        let own = path.join(id);
        if own.join("CURRENT").is_file() {
            dirs.push(own);
        }
    }
    for root in [path.join("Local Extension Settings"), path.join("Default/Local Extension Settings"), path.join("User Data/Default/Local Extension Settings")] {
        for (_, id, _) in WALLETS {
            let candidate = root.join(id);
            if candidate.join("CURRENT").is_file() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

/// Opens a copy of the database once and looks for either kind of vault: Phantom's
/// `.phantom-labs.encryption.encryptionKey`, or the key MetaMask/Rabby seal theirs under.
fn read_detected(dir: &Path) -> Result<Detected, String> {
    let entries = read_entries(dir)?;
    if let Some(phantom) = crate::wallets::phantom::find(&entries) {
        return Ok(Detected { wallet: "Phantom", folder: dir.to_path_buf(), passworder: None, phantom: Some(phantom), names: Vec::new() });
    }
    for (name, key) in [("MetaMask", "KeyringController"), ("Rabby", "keyringState")] {
        if let Some((_, raw)) = entries.iter().find(|(k, _)| k == key) {
            let bytes = serde_json::to_vec(raw).map_err(|e| e.to_string())?;
            let vault = vault_of(&bytes)?;
            let names = names_from_accounts(&entries);
            return Ok(Detected { wallet: name, folder: dir.to_path_buf(), passworder: Some(vault), phantom: None, names });
        }
    }
    Err(format!("No MetaMask, Rabby or Phantom vault in {}", dir.display()))
}

/// MetaMask's account labels: `AccountsController.internalAccounts.accounts.<id>.{address, metadata.name}`.
fn names_from_accounts(entries: &[(String, Value)]) -> Vec<(String, String)> {
    entries
        .iter()
        .find(|(k, _)| k == "AccountsController")
        .and_then(|(_, v)| v.get("internalAccounts"))
        .and_then(|v| v.get("accounts"))
        .and_then(Value::as_object)
        .map(|accounts| {
            accounts
                .values()
                .filter_map(|account| {
                    let address = account.get("address").and_then(Value::as_str)?;
                    let name = account.get("metadata").and_then(|m| m.get("name")).and_then(Value::as_str)?;
                    (!name.is_empty()).then(|| (address.to_lowercase(), name.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every entry of the storage, as parsed JSON (or as a string when it isn't JSON).
fn read_entries(dir: &Path) -> Result<Vec<(String, Value)>, String> {
    let copy = std::env::temp_dir().join(format!("accordo-vault-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&copy);
    let out = (|| -> Result<Vec<(String, Value)>, String> {
        copy_dir(dir, &copy)?;
        let _ = std::fs::remove_file(copy.join("LOCK"));
        let opts = DbOptions { create_if_missing: false, ..DbOptions::default() };
        let mut db = DB::open(&copy, opts).map_err(|e| format!("Can't open the wallet's database: {e}"))?;
        let mut it = db.new_iter().map_err(|e| format!("Can't read the wallet's database: {e}"))?;
        it.seek_to_first();
        let mut entries = Vec::new();
        while let Some((k, v)) = it.next() {
            let key = String::from_utf8_lossy(&k).into_owned();
            if key != "KeyringController" && key != "keyringState" && key != "AccountsController" && !key.starts_with(".phantom-labs.") {
                continue;
            }
            let value = serde_json::from_slice(&v).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&v).into_owned()));
            entries.push((key, value));
        }
        Ok(entries)
    })();
    let _ = std::fs::remove_dir_all(&copy);
    let entries = out?;
    if entries.is_empty() {
        return Err(format!("No wallet storage in {}", dir.display()));
    }
    Ok(entries)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("Can't read {}: {e}", from.display()))?;
    let entries = std::fs::read_dir(from).map_err(|e| match e.kind() {
        // The snap's home interface hides dot-folders: the folder exists but can't be opened.
        std::io::ErrorKind::PermissionDenied => "Accordo isn't allowed to open this folder (permission denied). A snap build cannot read dot-folders like ~/.config — run the export script in a terminal and use \"Choose file…\", or run the unpackaged build.".to_string(),
        _ => format!("Can't read {}: {e}", from.display()),
    })?;
    for entry in entries.flatten() {
        let target = to.join(entry.file_name());
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if meta.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|e| format!("Can't read {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// `{"vault": "<json string>"}` (current builds) or the vault object itself (older ones).
fn vault_of(raw: &[u8]) -> Result<Vault, String> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| "That entry isn't JSON — a different wallet version?".to_string())?;
    let inner = match value.get("vault").and_then(Value::as_str) {
        Some(text) => serde_json::from_str(text).map_err(|_| "The vault inside isn't JSON".to_string())?,
        None => value,
    };
    let field = |name: &str| inner.get(name).and_then(Value::as_str).map(str::to_string);
    let algorithm = inner.get("keyMetadata").and_then(|m| m.get("algorithm")).and_then(Value::as_str).unwrap_or("PBKDF2").to_string();
    let iterations = inner
        .get("keyMetadata")
        .and_then(|m| m.get("params"))
        .and_then(|p| p.get("iterations"))
        .and_then(Value::as_u64)
        .unwrap_or(600_000) as u32;
    Ok(Vault {
        data: field("data").ok_or("The vault has no encrypted data")?,
        iv: field("iv").ok_or("The vault has no IV")?,
        salt: field("salt").ok_or("The vault has no salt")?,
        iterations,
        algorithm,
    })
}

fn b64(text: &str, what: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| format!("The vault's {what} isn't base64 — that isn't a vault file"))
}

/// Opens the vault with `password`, using `iterations` (the field the person can correct).
/// Returns the accounts it holds: HD-derived ones plus the keys imported one by one.
pub fn open(detected: &Detected, password: &str, opts: Unseal) -> Result<Vec<Account>, String> {
    if let Some(phantom) = &detected.phantom {
        let found = crate::wallets::phantom::open(phantom, password)?;
        return Ok(found.into_iter().map(|(address, key, name)| Account { address, key: Zeroizing::new(key), name }).collect());
    }
    let vault = detected.passworder.as_ref().ok_or("no vault in this folder")?;
    open_passworder(vault, password, opts, &detected.names)
}

fn open_passworder(vault: &Vault, password: &str, opts: Unseal, names: &[(String, String)]) -> Result<Vec<Account>, String> {
    if !vault.algorithm.eq_ignore_ascii_case("PBKDF2") {
        return Err(format!("Unsupported key derivation: {} (only PBKDF2 is read)", vault.algorithm));
    }
    if password.is_empty() {
        return Err("Enter the wallet's password".to_string());
    }
    if !(1_000..=10_000_000).contains(&opts.iterations) {
        return Err(format!("{} isn't a plausible iteration count (1 000 – 10 000 000)", opts.iterations));
    }
    let (salt, iv, data) = (b64(&vault.salt, "salt")?, b64(&vault.iv, "iv")?, b64(&vault.data, "data")?);
    if salt.len() < 8 || data.len() < 16 {
        return Err("The vault's fields are too short to be a sealed vault".to_string());
    }


    let mut key = Zeroizing::new(vec![0u8; opts.cipher.key_len()]);
    match opts.hash {
        Hash::Sha256 => pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, opts.iterations, key.as_mut()),
        Hash::Sha512 => pbkdf2::pbkdf2_hmac::<Sha512>(password.as_bytes(), &salt, opts.iterations, key.as_mut()),
    }
    let plain = open_box(key.as_ref(), &iv, &data, opts.cipher)?;

    let value: Value = serde_json::from_slice(&plain).map_err(|_| "The opened vault isn't JSON".to_string())?;
    accounts(&unwrap_payload(value), names)
}

/// AES-256-GCM with whatever nonce length the wallet used: MetaMask's older vaults seal with a
/// 16-byte IV, newer ones with 12, and both are valid GCM nonces.
fn open_box(key: &[u8], iv: &[u8], data: &[u8], cipher: Cipher) -> Result<Vec<u8>, String> {
    let wrong = || "Wrong password, iterations, hash or cipher — the vault didn't open".to_string();
    macro_rules! open {
        ($alg:ty, $size:ty, $nonce:expr) => {
            AesGcm::<$alg, $size>::new_from_slice(key)
                .map_err(|e| format!("Bad key: {e}"))?
                .decrypt(&$nonce.into(), data)
                .map_err(|_| wrong())
        };
    }
    match (cipher, iv.len()) {
        (Cipher::Aes256, 12) => open!(Aes256, U12, <[u8; 12]>::try_from(iv).unwrap()),
        (Cipher::Aes256, 16) => open!(Aes256, U16, <[u8; 16]>::try_from(iv).unwrap()),
        (Cipher::Aes192, 12) => open!(Aes192, U12, <[u8; 12]>::try_from(iv).unwrap()),
        (Cipher::Aes192, 16) => open!(Aes192, U16, <[u8; 16]>::try_from(iv).unwrap()),
        (Cipher::Aes128, 12) => open!(Aes128, U12, <[u8; 12]>::try_from(iv).unwrap()),
        (Cipher::Aes128, 16) => open!(Aes128, U16, <[u8; 16]>::try_from(iv).unwrap()),
        (_, n) => Err(format!("This vault's IV is {n} bytes — only 12 and 16 are known IV sizes")),
    }
}


/// The payload ends up nested differently across wallet versions: a JSON string, an object under
/// `vault`, sometimes both at once. Peel it until the keyrings are on top.
fn unwrap_payload(mut value: Value) -> Value {
    for _ in 0..4 {
        if value.get("keyrings").is_some() {
            break;
        }
        value = match value {
            Value::String(inner) => match serde_json::from_str(&inner) {
                Ok(parsed) => parsed,
                Err(_) => return Value::String(inner),
            },
            Value::Object(mut map) => match map.remove("vault") {
                Some(inner) => inner,
                None => return Value::Object(map),
            },
            other => return other,
        };
    }
    value
}

/// What a payload looks like, without printing any of its values (for the "no keyrings" error).
fn shape(value: &Value) -> String {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}: {}", match v { Value::Array(a) => format!("array[{}]", a.len()), Value::String(s) => format!("string[{}]", s.len()), Value::Object(o) => format!("object[{}]", o.len()), other => other.to_string() }))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(a) => format!("array[{}]", a.len()),
        Value::String(s) => format!("string[{}]", s.len()),
        other => other.to_string(),
    }
}

/// Seed phrase → its accounts; then every imported key. Snap and hardware keyrings have no key in
/// the vault and are skipped (the caller says so in the toast).
/// The account's own key out of a keyring's `data`: `{"privateKey": "…"}`, `["…"]`, or the bare
/// string. MetaMask has used all three.
fn key_of(data: &Value) -> Option<String> {
    match data {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|v| v.as_str().map(str::to_string)),
        Value::Object(o) => ["privateKey", "private_key", "key"].iter().find_map(|k| o.get(*k).and_then(Value::as_str).map(str::to_string)),
        _ => None,
    }
}

/// A keyring's `data`: an object in some builds, a JSON string in others.
fn data_of(kr: &Value) -> Value {
    match kr.get("data") {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// `{"keyrings": […]}` or the array of keyrings itself.
fn keyrings_of(payload: &Value) -> Option<&Vec<Value>> {
    match payload {
        Value::Array(a) => Some(a),
        other => other.get("keyrings").and_then(Value::as_array),
    }
}

fn accounts(payload: &Value, names: &[(String, String)]) -> Result<Vec<Account>, String> {
    // Either `{"keyrings": […]}` or the array of keyrings on its own.
    let keyrings = keyrings_of(payload).ok_or_else(|| format!("The opened vault has no keyrings — payload: {}", shape(payload)))?;
    let mut out: Vec<Account> = Vec::new();
    let mut kinds: Vec<(String, usize)> = Vec::new();
    fn push(out: &mut Vec<Account>, address: String, key: Zeroizing<String>, names: &[(String, String)]) {
        if !out.iter().any(|a| a.address.eq_ignore_ascii_case(&address)) {
            let name = names.iter().find(|(a, _)| a.eq_ignore_ascii_case(&address)).map(|(_, n)| n.clone());
            out.push(Account { address, key, name });
        }
    }
    for kr in keyrings {
        let kind = kr.get("type").and_then(Value::as_str).unwrap_or("?");
        let data = data_of(kr);
        let accounts = kr.get("accounts").and_then(Value::as_array).map_or(0, Vec::len);
        let mnemonic = data.get("mnemonic").and_then(Value::as_str).map(str::to_string);
        match (kind, mnemonic, key_of(&data)) {
            ("HD Key Tree", Some(mnemonic), _) => {
                let count = data.get("numberOfAccounts").and_then(Value::as_u64).unwrap_or(accounts as u64).clamp(1, 50) as usize;
                let derived = crate::wallets::evm::from_phrase(&mnemonic, count)?;
                for (address, key) in derived {
                    push(&mut out, address, key, names);
                }
            }
            (_, _, Some(key)) => {
                if let Some(address) = crate::wallets::evm::address_of(&key) {
                    push(&mut out, address, Zeroizing::new(crate::wallets::evm::normalize_key(&key)), names);
                }
            }
            _ => {
                let count = accounts.max(1);
                match kinds.iter_mut().find(|(k, _)| k == kind) {
                    Some(slot) => slot.1 += count,
                    None => kinds.push((kind.to_string(), count)),
                }
            }
        }
    }
    if out.is_empty() {
        let _ = kinds.iter().map(|(k, n)| format!("{k} ×{n}")).collect::<Vec<_>>().join(", ");
        return Err(format!("This vault opened, but holds no exportable keys — only: {}. Snap and hardware keyrings don't keep a key in the vault.", kinds.iter().map(|(k, n)| format!("{k} ×{n}")).collect::<Vec<_>>().join(", ")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed_with(password: &str, iterations: u32, plain: &str, iv_len: usize) -> Vault {
        let b64 = base64::engine::general_purpose::STANDARD;
        let salt = [7u8; 32];
        let iv = vec![9u8; iv_len];
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut key);
        let ct = match iv_len {
            12 => AesGcm::<Aes256, U12>::new_from_slice(&key).unwrap().encrypt(&<[u8; 12]>::try_from(iv.as_slice()).unwrap().into(), plain.as_bytes()).unwrap(),
            _ => AesGcm::<Aes256, U16>::new_from_slice(&key).unwrap().encrypt(&<[u8; 16]>::try_from(iv.as_slice()).unwrap().into(), plain.as_bytes()).unwrap(),
        };
        Vault { data: b64.encode(&ct), iv: b64.encode(&iv), salt: b64.encode(salt), iterations, algorithm: "PBKDF2".into() }
    }

    fn detected(v: &Vault) -> Detected {
        Detected { wallet: "MetaMask", folder: std::path::PathBuf::from("/tmp"), passworder: Some(v.clone()), phantom: None, names: Vec::new() }
    }

    fn sealed(password: &str, iterations: u32, plain: &str) -> Vault {
        sealed_with(password, iterations, plain, 12)
    }

    /// How long one Check takes: PBKDF2 at 600k rounds, in whatever build this is.
    #[test]
    #[ignore]
    fn pbkdf2_600k_timing() {
        let salt = [1u8; 32];
        let mut key = [0u8; 32];
        let t = std::time::Instant::now();
        pbkdf2::pbkdf2_hmac::<Sha256>(b"password", &salt, 600_000, &mut key);
        println!("PBKDF2-SHA256 600k: {:?}", t.elapsed());
    }

    /// Which keys in the copied database hold a vault, and with which salt — a stale copy shows up
    /// here as a salt that isn't the newest one in the .log.
    #[test]
    #[ignore]
    fn list_vault_entries() {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = std::path::PathBuf::from(format!("{home}/.config/google-chrome/Default/Local Extension Settings/nkbihfbeogaeaoehlefnkodbefgpgknn"));
        let copy = std::env::temp_dir().join("accordo-vault-diag");
        let _ = std::fs::remove_dir_all(&copy);
        copy_dir(&dir, &copy).unwrap();
        let _ = std::fs::remove_file(copy.join("LOCK"));
        let mut db = DB::open(&copy, DbOptions { create_if_missing: false, ..DbOptions::default() }).unwrap();
        let mut it = db.new_iter().unwrap();
        it.seek_to_first();
        while let Some((k, v)) = it.next() {
            let text = String::from_utf8_lossy(&v);
            if text.contains("salt") {
                let salt = text.split("salt").nth(1).map(|t| t.chars().take(24).collect::<String>()).unwrap_or_default();
                println!("{} · {} B · {}", String::from_utf8_lossy(&k), v.len(), salt.replace('\\', ""));
            }
        }
    }

    /// Diagnostic for a real Phantom profile: the folder must be recognised and the wrong password
    /// must fail cleanly (checked by hand; no password is ever typed here).
    #[test]
    #[ignore]
    fn detect_the_real_phantom() {
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = format!("{home}/.config/google-chrome/Default/Local Extension Settings/bfnaelmomeimhlpmgjnjophhpkkoljpa");
        match detect(std::path::Path::new(&dir)) {
            Ok(d) => {
                println!("{} · {} · {}", d.wallet, d.summary(), d.folder.display());
                let names: Vec<_> = d.phantom.as_ref().map(|p| p.names.iter().take(3).cloned().collect()).unwrap_or_default();
                println!("names: {names:?} ({} total)", d.phantom.as_ref().map(|p| p.names.len()).unwrap_or(d.names.len()));
                println!("probe: {:?}", open(&d, "definitely-not-the-password", Unseal { hash: Default::default(), cipher: Default::default(), iterations: 10_000 }).map(|a| a.len()).map_err(|e| e.replace('\n', " ")));
            }
            Err(e) => println!("ERR {e}"),
        }
    }

    /// Diagnostic for a real machine: `cargo test -- --ignored detect_the_real_profiles`.
    #[test]
    #[ignore]
    fn detect_the_real_profiles() {
        let home = std::env::var("HOME").unwrap_or_default();
        for p in [
            format!("{home}/.config/google-chrome/Default"),
            format!("{home}/.config/google-chrome/Default/Local Extension Settings"),
            format!("{home}/.config/google-chrome/Default/Local Extension Settings/nkbihfbeogaeaoehlefnkodbefgpgknn"),
        ] {
            if p.ends_with("nkbihfbeogaeaoehlefnkodbefgpgknn") {
                // nothing
            }
            match detect(std::path::Path::new(&p)) {
                Ok(d) => {
                    let (data, iv, salt, iters) = match (&d.passworder, &d.phantom) {
                        (Some(v), _) => (v.data.len(), v.iv_bytes(), v.salt_bytes(), v.iterations),
                        (None, Some(ph)) => (0, 0, 0, ph.iterations),
                        (None, None) => (0, 0, 0, 0),
                    };
                    println!("  names: {:?} ({} total)", d.names.iter().take(3).map(|(_, n)| n.clone()).collect::<Vec<_>>(), d.names.len());
                    println!("{p}\n  => {} · data {data} src · iv {iv} B · salt {salt} B · iters {iters}\n  folder {}", d.wallet, d.folder.display());
                    let probe = open(&d, "definitely-not-the-password", Unseal { hash: Default::default(), cipher: Default::default(), iterations: iters });

                    println!("  probe: {:?}", probe.map(|a| a.len()).map_err(|e| e.replace('\n', " ")));
                }
                Err(e) => println!("{p}\n  => ERR {e}"),
            }
        }
    }

    /// MetaMask's own shape: the vault is a JSON string inside the entry, with its own keyMetadata.
    #[test]
    fn a_vault_entry_is_read_in_either_shape() {
        let inner = r#"{"data":"AA==","iv":"AA==","salt":"AA==","keyMetadata":{"algorithm":"PBKDF2","params":{"iterations":1234}}}"#;
        let wrapped = serde_json::json!({ "vault": inner }).to_string();
        let v = vault_of(wrapped.as_bytes()).unwrap();
        assert_eq!(v.iterations, 1234);
        assert_eq!(v.data, "AA==");
        assert_eq!(vault_of(inner.as_bytes()).unwrap().iterations, 1234);
        assert!(vault_of(b"{\"hello\":1}").is_err());
    }

    /// The password opens it; the wrong one doesn't; the iteration field can be corrected.
    #[test]
    fn the_password_opens_the_vault_and_accounts_come_out() {
        let plain = r#"{"keyrings":[
            {"type":"HD Key Tree","accounts":["0x1","0x2"],"data":{"mnemonic":"test test test test test test test test test test test junk","numberOfAccounts":2}},
            {"type":"Simple Key Pair","accounts":["0x3"],"data":{"privateKey":"0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"}},
            {"type":"snap","accounts":["0x4"],"data":{}}]}"#;
        let vault = sealed("correct horse", 1000, plain);

        let opts = Unseal { hash: Hash::Sha256, cipher: Cipher::Aes256, iterations: 1000 };
        let accounts = open(&detected(&vault), "correct horse", opts).unwrap();
        // The imported key is the same address as HD account #1 (the Hardhat pair), so it collapses.
        assert_eq!(accounts.len(), 2, "two HD accounts; the duplicate key adds nothing");
        assert_eq!(accounts[0].address, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");

        assert!(open(&detected(&vault), "wrong", opts).unwrap_err().contains("didn't open"));
        assert!(open(&detected(&vault), "correct horse", Unseal { iterations: 999, ..opts }).is_err(), "a wrong iteration count is a wrong key");
        assert!(open(&detected(&vault), "correct horse", Unseal { hash: Hash::Sha512, ..opts }).is_err(), "a wrong hash is a wrong key");
        assert!(open(&detected(&vault), "correct horse", Unseal { cipher: Cipher::Aes128, ..opts }).is_err(), "a wrong cipher is a wrong key");
        assert!(open(&detected(&vault), "", opts).is_err());

        // A real MetaMask vault seals with a 16-byte IV; both sizes must open.
        for iv_len in [12, 16] {
            let vault = sealed_with("correct horse", 1000, plain, iv_len);
            assert_eq!(vault.iv_bytes(), iv_len);
            assert_eq!(open(&detected(&vault), "correct horse", opts).unwrap().len(), 2, "iv {iv_len}");
        }
    }
}
