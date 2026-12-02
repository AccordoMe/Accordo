// SPDX-License-Identifier: GPL-3.0-or-later
//! `wallet-export <folder> [--out file] [--source name]`
//!
//! One folder in, one file out: opens the LevelDB a browser keeps an extension's storage in, finds
//! the encrypted vault by the key that wallet uses, decrypts it with the password typed on the
//! terminal, and writes the JSON Accordo's "Load from external wallets" reads:
//!
//!     {"accordo_wallet_import": 1, "source": "MetaMask", "seed": "…" | null,
//!      "derive": 4, "private_keys": ["0x…", …]}
//!
//! The folder may be the browser profile, its `Local Extension Settings` folder, or the wallet's
//! own folder inside it — all three are resolved. Nothing is sent anywhere and the password is not
//! stored; this runs on the person's own machine, by their own hand, on their own profile.

use std::path::{Path, PathBuf};

use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aead::Aead;
use aes_gcm::{aes::Aes256, AesGcm, KeyInit};
use base64::Engine;
use rusty_leveldb::{LdbIterator, Options, DB};
use serde_json::{json, Value};
use sha2::Sha256;
use zeroize::Zeroizing;

/// (display name, extension id, the storage key the vault hides under)
struct Wallet {
    name: &'static str,
    id: &'static str,
    key: &'static str,
}

const WALLETS: &[Wallet] = &[
    Wallet { name: "MetaMask", id: "nkbihfbeogaeaoehlefnkodbefgpgknn", key: "KeyringController" },
    Wallet { name: "Rabby", id: "acmacodkjbdgmoleebolmdjonilkdbch", key: "keyringState" },
];

/// Phantom: same shelf, but scrypt + NaCl secretbox — a different cipher, not wired up yet.
const PHANTOM_ID: &str = "bfnaelmomeimhlpmgjnjophhpkkoljpa";

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: wallet-export <profile or extension folder> [--out accordo_wallets.json] [--source NAME]");
        std::process::exit(2);
    };
    let mut out = PathBuf::from("accordo_wallets.json");
    let mut source: Option<String> = None;
    let rest: Vec<String> = args.collect();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--out" => {
                if let Some(v) = rest.get(i + 1) {
                    out = PathBuf::from(v);
                    i += 1;
                }
            }
            "--source" => {
                if let Some(v) = rest.get(i + 1) {
                    source = Some(v.clone());
                    i += 1;
                }
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if let Err(e) = run(Path::new(&path), &out, source.as_deref()) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(path: &Path, out: &Path, source: Option<&str>) -> Result<(), String> {
    if path.file_name().and_then(|n| n.to_str()) == Some(PHANTOM_ID) {
        return Err("Phantom uses scrypt + NaCl secretbox, which this tool doesn't read yet — export the phrase in Phantom itself".into());
    }
    let (wallet, raw) = scan(&storage_dirs(path))?;
    println!("{}", wallet.name);
    let vault = vault_of(&raw)?;
    let password = Zeroizing::new(
        rpassword::prompt_password(format!("{} password (not stored): ", wallet.name)).map_err(|e| format!("can't read the password: {e}"))?,
    );
    let payload = decrypt(&vault, &password)?;
    drop(password);

    let found = collect(&payload)?;
    if found.seed.is_none() && found.keys.is_empty() {
        return Err(format!("nothing portable in this vault — keyrings: {}", describe_keyrings(keyrings_of(&payload).map(Vec::as_slice).unwrap_or(&[]))));
    }

    let file = json!({
        "accordo_wallet_import": 1,
        "source": source.unwrap_or(wallet.name),
        "seed": found.seed,
        "derive": found.derive,
        "private_keys": found.keys,
    });
    std::fs::write(out, serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", out.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o600));
    }

    println!("seed phrase: {}", if file["seed"].is_null() { "no".to_string() } else { format!("yes, {} account(s)", file["derive"]) });
    println!("imported keys: {}", file["private_keys"].as_array().map_or(0, Vec::len));
    for (kind, n) in &found.skipped {
        println!("skipped {n} account(s) in a '{kind}' keyring — open that wallet itself to export them");
    }
    println!("wrote {} (mode 600) — it holds private keys, delete it after the import", out.display());
    Ok(())
}

/// Plausible LevelDB folders for the path: the folder itself, or a wallet's folder inside a
/// profile / `Local Extension Settings` / Chrome's `User Data/Default`.
fn storage_dirs(path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if path.join("CURRENT").is_file() {
        dirs.push(path.to_path_buf());
    }
    for w in WALLETS {
        let own = path.join(w.id);
        if own.join("CURRENT").is_file() {
            dirs.push(own);
        }
    }
    let roots = [
        path.join("Local Extension Settings"),
        path.join("Default/Local Extension Settings"),
        path.join("User Data/Default/Local Extension Settings"),
    ];
    for root in roots {
        for w in WALLETS {
            let candidate = root.join(w.id);
            if candidate.join("CURRENT").is_file() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

/// Opens each candidate on a copy and returns the wallet whose storage key is actually there.
/// Identity comes from the key, not the folder name, so a renamed or moved copy works the same.
fn scan(dirs: &[PathBuf]) -> Result<(&'static Wallet, Vec<u8>), String> {
    if dirs.is_empty() {
        return Err("no LevelDB here — point it at the browser profile, at …/Local Extension Settings, or at the wallet's own folder".to_string());
    }
    let mut last = None;
    for dir in dirs {
        match read_known_key(dir) {
            Ok(found) => return Ok(found),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| "no wallet found".to_string()))
}

/// The vault entry, read from a copy of the database (the browser holds a LOCK on the original).
fn read_known_key(dir: &Path) -> Result<(&'static Wallet, Vec<u8>), String> {
    let copy = std::env::temp_dir().join(format!("wallet-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&copy);
    copy_dir(dir, &copy)?;
    let _ = std::fs::remove_file(copy.join("LOCK"));

    let out = (|| -> Result<(&'static Wallet, Vec<u8>), String> {
        let opts = Options { create_if_missing: false, ..Options::default() };
        let mut db = DB::open(&copy, opts).map_err(|e| format!("can't open the database: {e}"))?;
        let mut it = db.new_iter().map_err(|e| format!("can't read the database: {e}"))?;
        it.seek_to_first();
        let mut found = None;
        while let Some((k, v)) = it.next() {
            if let Some(w) = WALLETS.iter().find(|w| w.key.as_bytes() == k.as_slice()) {
                found = Some((w, v));
                break;
            }
        }
        found.ok_or_else(|| format!("no known wallet key in {}", dir.display()))
    })();
    let _ = std::fs::remove_dir_all(&copy);
    out
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("can't create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("can't read {}: {e}", from.display()))?.flatten() {
        let target = to.join(entry.file_name());
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if meta.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|e| format!("can't copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// The sealed vault: `{data, iv, salt, keyMetadata}`. Both wallets wrap it in `{"vault": "<json>"}`,
/// and older builds stored the object itself — accept both.
fn vault_of(raw: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| "that entry isn't JSON — a different wallet version?".to_string())?;
    if let Some(inner) = value.get("vault").and_then(Value::as_str) {
        return serde_json::from_str(inner).map_err(|_| "the vault inside isn't JSON".to_string());
    }
    if value.get("data").is_some() {
        return Ok(value);
    }
    Err("that entry has no vault in it".to_string())
}

fn b64(v: &Value, field: &str) -> Result<Vec<u8>, String> {
    let text = v.get(field).and_then(Value::as_str).ok_or_else(|| format!("the vault has no '{field}'"))?;
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| format!("'{field}' isn't base64: {e}"))
}

/// PBKDF2-HMAC-SHA256(password, salt, iterations) → AES-256-GCM. MetaMask and Rabby both use this.
fn decrypt(vault: &Value, password: &str) -> Result<Value, String> {
    let meta = vault.get("keyMetadata").cloned().unwrap_or(Value::Null);
    let algorithm = meta.get("algorithm").and_then(Value::as_str).unwrap_or("PBKDF2");
    if algorithm != "PBKDF2" {
        return Err(format!("unknown KDF: {algorithm}"));
    }
    let iterations = meta.get("params").and_then(|p| p.get("iterations")).and_then(Value::as_u64).unwrap_or(600_000);
    let salt = b64(vault, "salt")?;
    let iv = b64(vault, "iv")?;
    let data = b64(vault, "data")?;

    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations as u32, key.as_mut());

    let plain = open_box(key.as_ref(), &iv, &data)?;
    let value: Value = serde_json::from_slice(&plain).map_err(|_| "the decrypted vault isn't JSON".to_string())?;
    Ok(unwrap_payload(value))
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


/// AES-256-GCM with the nonce length the wallet used (MetaMask seals with 16-byte IVs in older
/// vaults and 12-byte ones in newer; both are valid GCM nonces).
fn open_box(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let wrong = || "wrong password (AES-GCM tag check failed)".to_string();
    match iv.len() {
        12 => AesGcm::<Aes256, U12>::new_from_slice(key).map_err(|e| format!("bad key: {e}"))?.decrypt(&<[u8; 12]>::try_from(iv).map_err(|_| wrong())?.into(), data).map_err(|_| wrong()),
        16 => AesGcm::<Aes256, U16>::new_from_slice(key).map_err(|e| format!("bad key: {e}"))?.decrypt(&<[u8; 16]>::try_from(iv).map_err(|_| wrong())?.into(), data).map_err(|_| wrong()),
        n => Err(format!("that vault's IV is {n} bytes — only 12 and 16 are known")),
    }
}

struct Found {
    seed: Option<String>,
    derive: usize,
    keys: Vec<String>,
    skipped: Vec<(String, usize)>,
}

/// Seed phrase + per-account keys; what can't be exported is reported, not silently dropped.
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

/// A value's type and size, for the "nothing portable" message — never the value itself.
fn kind_of(value: &Value) -> String {
    match value {
        Value::String(s) => format!("string[{}]", s.len()),
        Value::Array(a) => format!("array[{}]", a.len()),
        Value::Object(o) => format!("object{{{}}}", o.keys().cloned().collect::<Vec<_>>().join("|")),
        Value::Number(n) => format!("number({n})"),
        Value::Bool(b) => format!("bool({b})"),
        Value::Null => "null".to_string(),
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

/// The keyrings' types and field names — never a value, so it is safe to print.
fn describe_keyrings(keyrings: &[Value]) -> String {
    keyrings
        .iter()
        .take(8)
        .map(|kr| {
            let kind = kr.get("type").and_then(Value::as_str).unwrap_or("?");
            let data = data_of(kr);
            let fields = match &data {
                Value::Object(o) => o.iter().map(|(k, v)| format!("{k}: {}", kind_of(v))).collect::<Vec<_>>().join("|"),
                other => kind_of(other),
            };
            format!("{kind}(data: {fields}, accounts: {})", kr.get("accounts").and_then(Value::as_array).map_or(0, Vec::len))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn collect(payload: &Value) -> Result<Found, String> {
    // The payload is either `{"keyrings": […]}` or the array of keyrings itself.
    let keyrings = keyrings_of(payload).ok_or_else(|| format!("the vault has no keyrings — payload: {}", shape(payload)))?;
    let mut found = Found { seed: None, derive: 0, keys: Vec::new(), skipped: Vec::new() };
    for kr in keyrings {
        let kind = kr.get("type").and_then(Value::as_str).unwrap_or("?");
        let data = data_of(kr);
        let accounts = kr.get("accounts").and_then(Value::as_array).map_or(0, Vec::len);
        let mnemonic = data.get("mnemonic").and_then(Value::as_str).map(str::to_string);
        match (kind, mnemonic, key_of(&data)) {
            ("HD Key Tree", Some(m), _) => {
                found.derive = found.derive.max(data.get("numberOfAccounts").and_then(Value::as_u64).unwrap_or(accounts as u64) as usize);
                found.seed = Some(m);
            }
            (_, _, Some(k)) => found.keys.push(k),
            _ => {
                if let Some(slot) = found.skipped.iter_mut().find(|(k, _)| k == kind) {
                    slot.1 += accounts.max(1);
                } else {
                    found.skipped.push((kind.to_string(), accounts.max(1)));
                }
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vault_is_read_from_either_shape() {
        let inner = r#"{"data":"AA==","iv":"AA==","salt":"AA=="}"#;
        let wrapped = format!(r#"{{"vault":{}}}"#, serde_json::to_string(inner).unwrap());
        assert!(vault_of(wrapped.as_bytes()).unwrap().get("data").is_some());
        assert!(vault_of(inner.as_bytes()).unwrap().get("data").is_some());
        assert!(vault_of(br#"{"hello":1}"#).is_err());
    }

    #[test]
    fn a_wrong_password_is_reported_not_panicking() {
        // A real-shaped vault with a made-up body: the AES-GCM tag check must fail cleanly.
        let vault: Value = serde_json::from_str(r#"{"data":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","iv":"AAAAAAAAAAAAAAAA","salt":"AAAAAAAAAAAAAAAAAAAAAA==","keyMetadata":{"algorithm":"PBKDF2","params":{"iterations":1000}}}"#).unwrap();
        let err = decrypt(&vault, "nope").unwrap_err();
        assert!(err.contains("wrong password"), "{err}");
    }

    #[test]
    fn a_sealed_vault_opens_with_its_password() {
        let b64 = base64::engine::general_purpose::STANDARD;
        let (salt, iv, password) = ([7u8; 32], [9u8; 12], "test-password");
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, 1000, &mut key);
        let inner = r#"{"keyrings":[{"type":"HD Key Tree","accounts":["0x1"],"data":{"mnemonic":"a b c","numberOfAccounts":1}}]}"#;
        let plain = serde_json::json!({ "vault": inner }).to_string();
        let ct = AesGcm::<Aes256, U12>::new_from_slice(&key).unwrap().encrypt(&iv.into(), plain.as_bytes()).unwrap();
        let vault: Value = serde_json::json!({
            "data": b64.encode(&ct),
            "iv": b64.encode(iv),
            "salt": b64.encode(salt),
            "keyMetadata": { "algorithm": "PBKDF2", "params": { "iterations": 1000 } },
        });
        let payload = decrypt(&vault, password).unwrap();
        assert_eq!(collect(&payload).unwrap().seed.as_deref(), Some("a b c"));
        assert!(decrypt(&vault, "another password").is_err());
    }

    #[test]
    fn keyrings_split_into_seed_keys_and_skips() {
        let payload: Value = serde_json::from_str(
            r#"{"keyrings":[
                {"type":"HD Key Tree","accounts":["0x1","0x2"],"data":{"mnemonic":"a b c","numberOfAccounts":2}},
                {"type":"Simple Key Pair","accounts":["0x3"],"data":{"privateKey":"0xk"}},
                {"type":"snap","accounts":["0x4","0x5"],"data":{}}]}"#,
        )
        .unwrap();
        let f = collect(&payload).unwrap();
        assert_eq!(f.seed.as_deref(), Some("a b c"));
        assert_eq!(f.derive, 2);
        assert_eq!(f.keys, vec!["0xk".to_string()]);
        assert_eq!(f.skipped, vec![("snap".to_string(), 2)]);
    }
}
