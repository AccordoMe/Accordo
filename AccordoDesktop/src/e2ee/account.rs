// SPDX-License-Identifier: GPL-3.0-or-later
//! The account's chat key on this computer (restoreKeyBackup, importE2EEBackupFile,
//! createKeyBackup in utils/e2ee.ts). Slow and blocking parts (PBKDF2, the secret store) run off
//! the UI thread. Errors are sentences for the user.

use serde_json::{json, Value};

use super::crypto::{same_public_key, DeviceKeypair};
use super::keystore::{self, blocking};
use super::phrase::normalize_secret;
use super::vault::{decrypt_vault, encrypt_vault, Vault};
use crate::api::client::Api;
use crate::api::e2ee::{self, KeyBackup};

/// Brings the key back from the backup sealed with the chat password, and keeps it here.
pub async fn restore_backup(api: Api, account: String, passphrase: String) -> Result<DeviceKeypair, String> {
    let blob = e2ee::get_backup(api).await.map_err(|e| match e.status {
        Some(404) => "There's no chat key backup on this account yet — set a chat password in the app where your chats open.".to_string(),
        Some(429) => "Too many restore attempts — try again in an hour.".to_string(),
        _ => format!("Couldn't load the backup: {}", e.message),
    })?;
    let vault = Vault { salt: blob.salt, iv: blob.iv, cipher: blob.ct, iter: blob.iter };
    let pass = normalize_secret(&passphrase);
    let opened = blocking(move || decrypt_vault(&vault, &pass).map_err(|_| "That password doesn't open the backup.".to_string())).await?;
    let pair: Value = serde_json::from_str(&opened).map_err(|_| "The backup is damaged.".to_string())?;
    let keypair = keypair_from(&pair["pub"], &pair["priv"]).ok_or("The backup is damaged.")?;
    install(account, keypair).await
}

/// A key file (`{public_key, private_key}`, as the web exports it). Only the account's current
/// key is accepted: the web would publish a different one, replacing the account's key and cutting
/// every chat off — here that file is refused instead.
pub async fn import_key_file(api: Api, account: String, account_key: Option<String>, contents: String) -> Result<DeviceKeypair, String> {
    let keypair = parse_key_file(&contents)?;
    match account_key {
        Some(current) if !same_public_key(&current, &keypair.public_jwk) => {
            return Err("This key file holds a different chat key than your account uses now (an older key, or another account's). Loading it would replace your account's key and lock every chat until members share keys again, so it wasn't loaded.".into());
        }
        Some(_) => {}
        // The account has no key yet: this one becomes it.
        None => {
            e2ee::publish_public_key(api, keypair.public_jwk.clone()).await.map_err(|e| format!("Couldn't publish the key: {}", e.message))?;
        }
    }
    install(account, keypair).await
}

/// Sets / changes the chat password: seals {priv, pub} with it and stores that on Accordo.
pub async fn create_backup(api: Api, keypair: DeviceKeypair, passphrase: String) -> Result<(), String> {
    let pass = normalize_secret(&passphrase);
    // Same JSON as the web: {"priv": "<jwk>", "pub": "<jwk>"}.
    let plain = json!({ "priv": keypair.private_jwk, "pub": keypair.public_jwk }).to_string();
    let vault = blocking(move || Ok(encrypt_vault(&plain, &pass))).await?;
    let backup = KeyBackup { v: 1, kdf: "vault-PBKDF2-SHA256".into(), iter: vault.iter, salt: vault.salt, iv: vault.iv, ct: vault.cipher, public_key: keypair.public_jwk.clone() };
    e2ee::put_backup(api, backup).await.map_err(|e| format!("Couldn't save the backup: {}", e.message))?;
    Ok(())
}

/// When to apply the chat key's lifetime (App settings → Storage): only with a backup on Accordo,
/// which brings a deleted key back — without one, deleting it would lose the encrypted chats.
#[derive(Debug, Clone, Copy)]
pub struct Keep {
    pub lifetime: keystore::Lifetime,
    pub started_ms: i64,
    pub has_backup: bool,
}

/// Loads this computer's key for the account (`account`: id@server; `server_key`: its public key
/// on the server, to tell an old shared entry apart). A key whose lifetime ran out is deleted
/// first, and the account then has none here.
pub async fn load(account: String, previous: String, user_id: i64, server_key: Option<String>, keep: Keep) -> Result<Option<DeviceKeypair>, String> {
    blocking(move || {
        if keep.has_backup {
            if let Err(e) = keystore::expire(&account, keep.lifetime, chrono::Utc::now().timestamp_millis(), keep.started_ms) {
                tracing::warn!("chat key: couldn't check its lifetime: {e}");
            }
        }
        keystore::load(&account, &previous, user_id, server_key.as_deref())
    })
    .await
}

/// Applies the lifetime while the app runs; Ok(true): it ran out and the key was deleted here.
pub async fn expire(account: String, keep: Keep) -> Result<bool, String> {
    if !keep.has_backup {
        return Ok(false);
    }
    blocking(move || keystore::expire(&account, keep.lifetime, chrono::Utc::now().timestamp_millis(), keep.started_ms)).await
}

/// "Download key file" (exportE2EEBackupFile): the web's JSON exactly, so either app loads it.
/// Saved into Downloads, readable by this user only — it holds the private key. The path written.
pub async fn save_key_file(username: String, keypair: DeviceKeypair) -> Result<String, String> {
    let now = chrono::Utc::now();
    let text = key_file(&username, &keypair, now)?;
    let who: String = username.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).collect();
    let name = format!("accordo_e2ee_keys_{}_{}", if who.is_empty() { "backup" } else { &who }, now.format("%Y-%m-%d"));
    blocking(move || write_private(&name, text.as_bytes())).await
}

/// The key file's text (what parse_key_file reads back).
pub fn key_file(username: &str, keypair: &DeviceKeypair, now: chrono::DateTime<chrono::Utc>) -> Result<String, String> {
    let jwk = |text: &str| serde_json::from_str::<Value>(text).map_err(|_| "The chat key on this computer is damaged.".to_string());
    let file = json!({
        "app": "Accordo",
        "type": "e2ee_keypair_backup",
        "version": "1.0",
        "username": username,
        "exported_at": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "public_key": jwk(&keypair.public_jwk)?,
        "private_key": jwk(&keypair.private_jwk)?,
    });
    serde_json::to_string_pretty(&file).map_err(|e| e.to_string())
}

/// `<Downloads>/<stem>.json` (or "<stem> (1).json" if taken), created owner-only.
fn write_private(stem: &str, bytes: &[u8]) -> Result<String, String> {
    use std::io::Write;
    let dir = crate::media::downloads_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't open {}: {e}", dir.display()))?;
    let mut n = 0;
    loop {
        let path = dir.join(if n == 0 { format!("{stem}.json") } else { format!("{stem} ({n}).json") });
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        match open.open(&path) {
            Ok(mut f) => {
                f.write_all(bytes).map_err(|e| format!("Couldn't write {}: {e}", path.display()))?;
                return Ok(path.display().to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 100 => n += 1,
            Err(e) => return Err(format!("Couldn't write {}: {e}", path.display())),
        }
    }
}

/// Forgets the key on this computer.
pub async fn forget(account: String) -> Result<(), String> {
    blocking(move || keystore::delete(&account)).await
}

/// A key file as the web writes it: `{app, type, public_key, private_key}`, the keys as JWK
/// objects (or JWK text).
pub fn parse_key_file(contents: &str) -> Result<DeviceKeypair, String> {
    let parsed: Value = serde_json::from_str(contents).map_err(|_| "This isn't an Accordo key file (not JSON).".to_string())?;
    if parsed.get("private_key").is_none() || parsed.get("public_key").is_none() {
        return Err("Invalid key file: missing public or private key.".into());
    }
    keypair_from(&parsed["public_key"], &parsed["private_key"]).ok_or_else(|| "The key file is damaged.".into())
}

fn keypair_from(public: &Value, private: &Value) -> Option<DeviceKeypair> {
    let text = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(_) => Some(v.to_string()),
        _ => None,
    };
    let keypair = DeviceKeypair::from_jwk(&text(public)?, &text(private)?)?;
    keypair.self_test().then_some(keypair)
}

async fn install(account: String, keypair: DeviceKeypair) -> Result<DeviceKeypair, String> {
    let to_store = keypair.clone();
    blocking(move || keystore::save(&account, &to_store)).await.map_err(|e| format!("Couldn't keep the key in the system's secret store: {e}"))?;
    Ok(keypair)
}

/// Where this computer stands with the account's chat key.
#[derive(Debug, Clone, Default)]
pub enum ChatKey {
    #[default]
    Loading,
    /// No key here (a new device): restore it from the backup or a key file.
    Missing,
    /// The account's key is here: encrypted chats open.
    Ready(DeviceKeypair),
    /// A key is here, but not the account's (rotated elsewhere, or a reused account id).
    Different(DeviceKeypair),
    /// The system's secret store couldn't be used.
    NoStore(String),
}

impl ChatKey {
    pub fn from_loaded(loaded: Result<Option<DeviceKeypair>, String>, account_key: Option<&str>) -> Self {
        match loaded {
            Err(e) => ChatKey::NoStore(e),
            Ok(None) => ChatKey::Missing,
            Ok(Some(kp)) if account_key.is_some_and(|a| same_public_key(a, &kp.public_jwk)) => ChatKey::Ready(kp),
            Ok(Some(kp)) => ChatKey::Different(kp),
        }
    }

    pub fn keypair(&self) -> Option<&DeviceKeypair> {
        match self {
            ChatKey::Ready(kp) => Some(kp),
            _ => None,
        }
    }
}
