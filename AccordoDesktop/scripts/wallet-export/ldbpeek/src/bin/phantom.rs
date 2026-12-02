// SPDX-License-Identifier: GPL-3.0-or-later
//! `phantom-export <Phantom extension folder> [--out file]`
//!
//! Phantom seals its keys differently from MetaMask: a KDF from the password to a **master key**,
//! then a second KDF from that master key to every stored secret, with NaCl secretbox
//! (XSalsa20-Poly1305) on both layers. Every blob carries its own `salt`, `nonce` and `kdf`:
//!
//! ```text
//! .phantom-labs.encryption.encryptionKey  { encryptedKey: {encrypted, nonce, salt, kdf, iterations} }
//! .phantom-labs.vault.privateKey.<id>     { content:        {…same fields…} }
//! .phantom-labs.vault.seed.<id>           the same shape, when the wallet has a phrase
//! .phantom-labs.vault.secrets             { privateKeyIdentifiers, seedIdentifiers }
//! ```
//!
//! Two KDFs are in the wild and the blob says which: `pbkdf2` (SHA-256, `iterations` rounds) and
//! `scrypt` (N=4096, r=8, p=1 — the `iterations` field on those is a leftover and is ignored).
//! The secretbox ciphertext is MAC-first, as NaCl writes it.
//!
//! The output is Accordo's wallet-import JSON: 32-byte keys that give an EVM address are exported,
//! Solana's ed25519 keys are counted and skipped (Accordo's wallet list is EVM-only).

use std::path::{Path, PathBuf};

use base64::Engine as _;
use rusty_leveldb::{LdbIterator, Options, DB};
use scrypt::{scrypt, Params};
use serde_json::{json, Value};
use zeroize::Zeroizing;

/// scrypt presets to try, most common first: Phantom's current N=4096 leads, the rest are older.
const SCRYPT: &[(u64, u32, u32)] = &[(4096, 8, 1), (16384, 8, 1), (32768, 8, 1), (1024, 8, 1)];
/// PBKDF2 round counts: whatever the blob records, then the two Phantom has used.
const PBKDF2_FALLBACKS: &[u32] = &[10_000, 600_000];

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: phantom-export <Phantom extension folder> [--out accordo_wallets.json]");
        std::process::exit(2);
    };
    let mut out = PathBuf::from("accordo_wallets.json");
    let rest: Vec<String> = args.collect();
    if let Some(i) = rest.iter().position(|a| a == "--out") {
        if let Some(v) = rest.get(i + 1) {
            out = PathBuf::from(v);
        }
    }

    let entries = read_storage(Path::new(&dir))?;
    let encryption_key = entry(&entries, ".phantom-labs.encryption.encryptionKey")?;
    let secrets = entry(&entries, ".phantom-labs.vault.secrets").ok();

    let password = Zeroizing::new(rpassword::prompt_password("Phantom password (not stored): ").map_err(|e| format!("can't read the password: {e}"))?);
    let master = open_layer(&encryption_key, password.as_bytes(), "the master key")?;

    // Every identifier Phantom knows, so a key is never silently lost.
    let ids: Vec<String> = secrets
        .as_ref()
        .and_then(|s| s.get("privateKeyIdentifiers"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_else(|| entries.iter().filter_map(|(k, _)| k.strip_prefix(".phantom-labs.vault.privateKey.").map(str::to_string)).collect());

    let mut keys: Vec<(String, String, &'static str)> = Vec::new();
    let mut other = 0usize;
    for id in &ids {
        let key = format!(".phantom-labs.vault.privateKey.{id}");
        let Ok(blob) = entry(&entries, &key) else { continue };
        match open_layer_quiet(&blob, master.as_ref(), "this key", true) {
            Ok(plain) => match interpret(&plain) {
                Some((address, key, chain)) => {
                    if !keys.iter().any(|(a, _, _)| *a == address) {
                        keys.push((address, key, chain));
                    }
                }
                None => {
                    let shape = match serde_json::from_slice::<Value>(&plain) {
                        Ok(json) => describe(&json),
                        Err(_) => format!("{} bytes, not JSON", plain.len()),
                    };
                    println!("  {id}: {shape}");
                    other += 1;
                }
            },
            Err(e) => eprintln!("  {id}: {e}"),
        }
    }

    // A phrase, when the wallet was created rather than imported: Accordo derives the accounts.
    let mut seed = None;
    let mut derive = 0usize;
    for (k, blob) in &entries {
        if !k.starts_with(".phantom-labs.vault.seed.") {
            continue;
        }
        if let Ok(plain) = open_layer(blob, master.as_ref(), "the seed") {
            // Either a 12/24-word phrase or BIP-39 entropy ({"entropy": {0:..,1:..}}).
            if let Ok(text) = String::from_utf8(plain.to_vec()) {
                let text = text.trim().to_string();
                let words = text.split_whitespace().count();
                if matches!(words, 12 | 15 | 18 | 21 | 24) {
                    derive = words;
                    seed = Some(text);
                }
            }
        }
    }

    if keys.is_empty() && seed.is_none() {
        return Err(format!("opened, but found no keys to import ({other} unreadable entry(ies))"));
    }

    keys.sort_by(|a, b| a.0.cmp(&b.0));
    let file = json!({
        "accordo_wallet_import": 1,
        "source": "Phantom",
        "seed": seed,
        "derive": derive,
        "private_keys": keys.iter().map(|(_, k, _)| k.clone()).collect::<Vec<_>>(),
    });
    std::fs::write(&out, serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", out.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o600));
    }

    for (address, _, chain) in &keys {
        println!("  {chain:<6} {address}");
    }
    let evm_count = keys.iter().filter(|(a, _, _)| a.starts_with("0x")).count();
    println!("keys: {} (EVM {evm_count}, Solana {})", keys.len(), keys.len() - evm_count);
    if other > 0 {
        println!("unreadable: {other} entry(ies) — see the shape lines above");
    }
    println!("wrote {} (mode 600) — it holds private keys, delete it after the import", out.display());
    Ok(())
}

/// One decrypted entry → (address, key as Accordo stores it, chain). Handles both the bare key (32
/// bytes secp256k1 or 64 bytes ed25519) and Phantom's wrapper `{chainType, privateKey: {bytes,
/// encoding}}`.
fn interpret(plain: &[u8]) -> Option<(String, String, &'static str)> {
    if let Ok(json) = serde_json::from_slice::<Value>(plain) {
        let chain = json.get("chainType").and_then(Value::as_str).unwrap_or_default().to_string();
        let inner = json.get("privateKey").cloned().unwrap_or(Value::Null);
        if let Some(bytes) = bytes_of(&inner) {
            return from_raw(&bytes, &chain);
        }
    }
    from_raw(plain, "")
}

/// The raw bytes inside a key blob. Phantom writes `{data: [64 numbers], type: "solana"}`; the
/// same wrapper has also carried `{bytes: "<text>", encoding: "base64" | "base58"}`.
fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    if let Value::String(text) = value {
        return decode_text(text, "base64");
    }
    let node = value.get("data").or_else(|| value.get("bytes"))?;
    match node {
        Value::Array(items) => items.iter().map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok())).collect(),
        Value::String(text) => decode_text(text, value.get("encoding").and_then(Value::as_str).unwrap_or("base64")),
        _ => None,
    }
}

fn decode_text(text: &str, encoding: &str) -> Option<Vec<u8>> {
    match encoding {
        "base58" => bs58::decode(text).into_vec().ok(),
        "hex" => (0..text.len() / 2).map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()).collect(),
        _ => base64::engine::general_purpose::STANDARD.decode(text).ok(),
    }
}

fn from_raw(bytes: &[u8], chain_hint: &str) -> Option<(String, String, &'static str)> {
    match bytes.len() {
        // secp256k1: an EVM key.
        32 if evm_address(bytes).is_some() => {
            let address = evm_address(bytes)?;
            Some((address, format!("0x{}", hex(bytes)), "EVM"))
        }
        // ed25519 seed: Phantom's `chainType: solana` entries.
        32 => {
            let signing = ed25519_dalek::SigningKey::from_bytes(bytes.try_into().ok()?);
            let address = sol::address(&signing);
            Some((address, sol::secret(&signing), "Solana"))
        }
        64 => {
            // seed ‖ public key, as Phantom stores Solana secrets.
            let seed: [u8; 32] = bytes[..32].try_into().ok()?;
            let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
            if signing.verifying_key().as_bytes()[..] != bytes[32..] {
                return None;
            }
            let address = sol::address(&signing);
            let _ = chain_hint;
            Some((address, bs58::encode(bytes).into_string(), "Solana"))
        }
        _ => None,
    }
}

/// base58 of the public key / of the 64-byte secret, matching `wallets/sol.rs`.
mod sol {
    pub fn address(signing: &ed25519_dalek::SigningKey) -> String {
        bs58::encode(signing.verifying_key().as_bytes()).into_string()
    }

    pub fn secret(signing: &ed25519_dalek::SigningKey) -> String {
        let mut bytes = [0u8; 64];
        bytes[..32].copy_from_slice(&signing.to_bytes());
        bytes[32..].copy_from_slice(signing.verifying_key().as_bytes());
        bs58::encode(bytes).into_string()
    }
}

/// A JSON payload's shape — field names, types and sizes, never a value.
fn describe(value: &Value) -> String {
    describe_at(value, 0)
}

fn describe_at(value: &Value, depth: usize) -> String {
    if depth > 2 {
        return kind_of(value);
    }
    match value {
        Value::Object(map) => {
            let fields = map.iter().map(|(k, v)| format!("{k}: {}", describe_at(v, depth + 1))).collect::<Vec<_>>().join(", ");
            format!("{{{fields}}}")
        }
        Value::Array(a) => format!("array[{}] of {}", a.len(), a.first().map(|v| describe_at(v, depth + 1)).unwrap_or_else(|| "-".into())),
        other => kind_of(other),
    }
}

fn kind_of(value: &Value) -> String {
    match value {
        Value::String(s) => format!("string[{}]", s.len()),
        Value::Number(n) => format!("number({n})"),
        Value::Bool(b) => format!("bool({b})"),
        Value::Null => "null".into(),
        Value::Array(a) => format!("array[{}]", a.len()),
        Value::Object(o) => format!("object[{}]", o.len()),
    }
}

/// Every `.phantom-labs.*` entry of the storage, parsed as JSON.
fn read_storage(dir: &Path) -> Result<Vec<(String, Value)>, String> {
    let copy = std::env::temp_dir().join(format!("phantom-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&copy);
    copy_dir(dir, &copy)?;
    let _ = std::fs::remove_file(copy.join("LOCK"));
    let mut out = Vec::new();
    {
        let mut db = DB::open(&copy, Options { create_if_missing: false, ..Options::default() }).map_err(|e| format!("can't open the database: {e}"))?;
        let mut it = db.new_iter().map_err(|e| format!("can't read the database: {e}"))?;
        it.seek_to_first();
        while let Some((k, v)) = it.next() {
            if !k.starts_with(b".phantom-labs.") {
                continue;
            }
            let key = String::from_utf8_lossy(&k).into_owned();
            if !(key.contains("vault") || key.contains("encryption")) {
                continue;
            }
            let value = serde_json::from_slice(&v).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&v).into_owned()));
            out.push((key, value));
        }
    }
    let _ = std::fs::remove_dir_all(&copy);
    if out.is_empty() {
        return Err("no Phantom storage here — point it at …/Local Extension Settings/bfnaelmomeimhlpmgjnjophhpkkoljpa".to_string());
    }
    Ok(out)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("can't read {}: {e}", from.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("can't read {}: {e}", from.display()))?.flatten() {
        let target = to.join(entry.file_name());
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if meta.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|e| format!("can't read {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn entry(entries: &[(String, Value)], key: &str) -> Result<Value, String> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).ok_or_else(|| format!("{key} is missing — is this the Phantom folder?"))
}

/// The sealed blob inside an entry (`{encryptedKey: {…}}` or `{content: {…}}`) and how it was sealed.
fn sealed(entry: &Value) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>, String, u32), String> {
    let block = entry.get("encryptedKey").or_else(|| entry.get("content")).unwrap_or(entry);
    let text = |name: &str| block.get(name).and_then(Value::as_str).map(str::to_string);
    let encrypted = text("encrypted").ok_or("no 'encrypted' field")?;
    let nonce = text("nonce").ok_or("no 'nonce' field")?;
    let salt = text("salt").ok_or("no 'salt' field")?;
    let kdf = block.get("kdf").and_then(Value::as_str).unwrap_or("pbkdf2").to_string();
    let iterations = block.get("iterations").and_then(Value::as_u64).unwrap_or(10_000) as u32;
    // Phantom stores base58; base64 is accepted too in case a build changes its mind.
    let decode = |s: &str| {
        bs58::decode(s)
            .into_vec()
            .map_err(|e| e.to_string())
            .or_else(|_| base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| format!("neither base58 nor base64: {e}")))
    };
    Ok((decode(&encrypted)?, decode(&nonce)?, decode(&salt)?, kdf, iterations))
}

/// Every reasonable reading of "the password": as typed, NFKD-normalised (what BIP-39 does to
/// phrases), and SHA-256 of it — some builds hash first.
fn password_variants(password: &[u8]) -> Vec<(String, Vec<u8>)> {
    use sha2::Digest;
    let text = String::from_utf8_lossy(password).to_string();
    let mut out = vec![("raw".to_string(), password.to_vec())];
    use unicode_normalization::UnicodeNormalization;
    let nfkd: String = text.nfkd().collect();
    if nfkd.as_bytes() != password {
        out.push(("nfkd".to_string(), nfkd.into_bytes()));
    }
    out.push(("sha256".to_string(), sha2::Sha256::digest(password).to_vec()));
    out
}

/// The two ways a secretbox ciphertext can be laid out: NaCl (MAC first) and IETF (tag last).
#[derive(Clone, Copy, Debug)]
enum Layout {
    MacFirst,
    TagLast,
}

/// Opens one layer: password (+ salt) → key → secretbox. The blob says which KDF it used.
fn open_layer(entry: &Value, password: &[u8], what: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    open_layer_quiet(entry, password, what, false)
}

fn open_layer_quiet(entry: &Value, password: &[u8], what: &str, quiet: bool) -> Result<Zeroizing<Vec<u8>>, String> {
    let (_, _, _, kdf, iterations) = sealed(entry)?;
    let mut tried: Vec<String> = Vec::new();

    let mut kdfs: Vec<(String, Kdf)> = Vec::new();
    if kdf.eq_ignore_ascii_case("scrypt") {
        for preset in SCRYPT {
            kdfs.push((format!("scrypt N={} r={} p={}", preset.0, preset.1, preset.2), Kdf::Scrypt(*preset)));
        }
    }
    for rounds in std::iter::once(iterations).chain(PBKDF2_FALLBACKS.iter().copied()).filter(|r| *r > 0) {
        kdfs.push((format!("pbkdf2 {rounds}"), Kdf::Pbkdf2(rounds)));
    }

    for (password_label, candidate) in password_variants(password) {
        for (kdf_label, kdf) in &kdfs {
            for layout in [Layout::MacFirst, Layout::TagLast] {
                match open_with(entry, &candidate, *kdf, layout) {
                    Ok(opened) => {
                        if !quiet {
                            println!("  {kdf_label}, password {password_label}, layout {layout:?}");
                        }
                        return Ok(Zeroizing::new(opened));
                    }
                    Err(_) => tried.push(format!("{kdf_label}/{password_label}/{layout:?}")),
                }
            }
        }
    }
    Err(format!("{what} didn't open — {} combinations tried", tried.len()))
}

#[derive(Clone, Copy)]
enum Kdf {
    Scrypt((u64, u32, u32)),
    Pbkdf2(u32),
}

fn open_with(entry: &Value, password: &[u8], kdf: Kdf, layout: Layout) -> Result<Vec<u8>, String> {
    let (encrypted, nonce, salt, _, _) = sealed(entry)?;
    let mut key = Zeroizing::new([0u8; 32]);
    match kdf {
        Kdf::Pbkdf2(rounds) => pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, &salt, rounds, key.as_mut()),
        Kdf::Scrypt((n, r, p)) => {
            let params = Params::new((n as f64).log2() as u8, r, p, 32).map_err(|e| format!("bad scrypt parameters: {e}"))?;
            scrypt(password, &salt, &params, key.as_mut()).map_err(|e| format!("scrypt failed: {e}"))?;
        }
    }
    secretbox_open(&encrypted, &nonce, key.as_ref(), layout).ok_or_else(|| "secretbox MAC check failed".to_string())
}

/// NaCl secretbox: XSalsa20-Poly1305 with the 16-byte MAC **first**. The RustCrypto AEAD wants the
/// tag last, so the halves are swapped.
fn secretbox_open(cipher: &[u8], nonce: &[u8], key: &[u8], layout: Layout) -> Option<Vec<u8>> {
    use xsalsa20poly1305::aead::{Aead, KeyInit};
    use xsalsa20poly1305::Nonce;
    if cipher.len() < 16 || nonce.len() != 24 || key.len() != 32 {
        return None;
    }
    // NaCl writes the 16-byte MAC first; the IETF AEAD wants it last.
    let mut ietf = Vec::with_capacity(cipher.len());
    match layout {
        Layout::MacFirst => {
            let (tag, body) = cipher.split_at(16);
            ietf.extend_from_slice(body);
            ietf.extend_from_slice(tag);
        }
        Layout::TagLast => ietf.extend_from_slice(cipher),
    }
    let aead = xsalsa20poly1305::XSalsa20Poly1305::new(xsalsa20poly1305::Key::from_slice(key));
    aead.decrypt(Nonce::from_slice(nonce), ietf.as_ref()).ok()
}

/// A 32-byte key's checksummed EVM address — how a secp256k1 key is told from an ed25519 one.
fn evm_address(key: &[u8]) -> Option<String> {
    let signing = k256::ecdsa::SigningKey::from_slice(key).ok()?;
    let point = signing.verifying_key().to_encoded_point(false);
    let hash = keccak(&point.as_bytes()[1..]);
    Some(eip55(&hex(&hash[12..])))
}

fn keccak(bytes: &[u8]) -> [u8; 32] {
    use sha3::{Digest, Keccak256};
    let mut out = [0u8; 32];
    out.copy_from_slice(&Keccak256::digest(bytes));
    out
}

/// EIP-55: lowercase hex, then letters upper-cased where a nibble of its own hash is ≥ 8.
fn eip55(lower_hex: &str) -> String {
    let lower = lower_hex.to_ascii_lowercase();
    let hash = keccak(lower.as_bytes());
    let mut out = String::with_capacity(lower.len() + 2);
    out.push_str("0x");
    for (i, ch) in lower.chars().enumerate() {
        let nibble = (hash[i / 2] >> (if i % 2 == 0 { 4 } else { 0 })) & 0x0f;
        out.push(if ch.is_ascii_alphabetic() && nibble >= 8 { ch.to_ascii_uppercase() } else { ch });
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EIP-55 against the spec's own example.
    #[test]
    fn checksums_are_eip55() {
        assert_eq!(eip55("5aaeb6053f3e94c9b9a09f33669435e7ef1beaed"), "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed");
        assert_eq!(eip55("fb6916095ca1df60bb79ce92ce3ea74c37c5d359"), "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359");
    }

    /// A key that isn't secp256k1 (a Solana ed25519 key is 32 bytes too) gives no address.
    #[test]
    fn a_random_32_bytes_is_not_a_key() {
        let key = [0u8; 32];
        assert!(evm_address(&key).is_none());
    }

    /// The blob's shape: kdf and iterations come from the entry, base58 is decoded.
    #[test]
    fn a_blob_is_read() {
        let blob: Value = serde_json::json!({
            "encryptedKey": { "digest": "sha256", "encrypted": "3yZe7d", "iterations": 10000, "kdf": "scrypt", "nonce": "3yZe7d", "salt": "3yZe7d" }
        });
        let (_, _, _, kdf, iters) = sealed(&blob).unwrap();
        assert_eq!(kdf, "scrypt");
        assert_eq!(iters, 10_000);
    }
}
