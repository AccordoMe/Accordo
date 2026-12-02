// SPDX-License-Identifier: GPL-3.0-or-later
//! Is there a newer version on GitHub? Only asked when the person presses the button in
//! Settings → About: nothing about this computer, the account or the server is sent — one plain
//! GET to GitHub, and only the version number is looked at.
//!
//! The repository holds three clients (desktop, Android, core), each released under its own tag
//! prefix — so "the newest release" is not necessarily this app's. The list of releases is filtered
//! by [`TAG_PREFIXES`], drafts and prereleases are skipped, and the newest match is the answer.
//!
//! When no desktop release exists yet, the version in `AccordoDesktop/Cargo.toml` on `main` is read
//! instead — that way the check is useful before the first tag is pushed, and switches to releases
//! by itself afterwards.

/// The repository the app is published in.
pub const REPO: &str = "AccordoMe/Accordo";
/// What this build is.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Tag prefixes this app's releases carry, newest naming first. `desktop-v0.2.0` is what the release
/// instructions use; the `linux-clients…` spellings are accepted too, so a renamed prefix doesn't
/// make older tags invisible.
pub const TAG_PREFIXES: &[&str] = &["desktop-v", "linux-clients-v", "linux-clients_v"];

/// Where a newer version can be had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Without a leading `v`: "0.2.0".
    pub version: String,
    /// The release page, or the repository when the version came from `Cargo.toml`.
    pub url: String,
    /// The release notes (may be long; the card shows the first lines).
    pub notes: Option<String>,
    /// "2026-12-02" — the release date, when GitHub says it.
    pub date: Option<String>,
}

/// Asks GitHub. `Ok` even when this build is the latest — compare with [`newer`].
pub async fn check() -> Result<Release, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(format!("accordo-native/{VERSION}"))
        .build()
        .map_err(|e| e.to_string())?;

    // The list, not `/releases/latest`: that one returns the newest release of the whole repository,
    // which may be an Android or core release. A hundred entries, so a run of other clients' releases
    // can't push ours off the first page.
    let api = format!("https://api.github.com/repos/{REPO}/releases?per_page=100");
    let reply = client.get(&api).send().await.map_err(|e| format!("Can't reach GitHub: {e}"))?;
    match reply.status().as_u16() {
        200 => {
            let list: Vec<serde_json::Value> = reply.json().await.map_err(|_| "GitHub answered something that isn't JSON".to_string())?;
            match pick_release(&list) {
                Some(release) => Ok(release),
                // No release of this client yet: read the version the source declares.
                None => published_version(&client).await,
            }
        }
        403 | 429 => Err("GitHub is rate-limiting this address — try again in a few minutes".into()),
        other => Err(format!("GitHub answered HTTP {other}")),
    }
}

/// The newest published release of *this* client: GitHub lists newest first, so the first match is
/// the one to offer. Drafts and prereleases are passed over.
pub fn pick_release(list: &[serde_json::Value]) -> Option<Release> {
    list.iter()
        .filter(|r| !r.get("draft").and_then(serde_json::Value::as_bool).unwrap_or(false))
        .filter(|r| !r.get("prerelease").and_then(serde_json::Value::as_bool).unwrap_or(false))
        .find_map(parse_release)
}

/// One release → what the card shows. `None` when the tag is another client's (or unreadable).
pub fn parse_release(body: &serde_json::Value) -> Option<Release> {
    let tag = body.get("tag_name").and_then(|v| v.as_str())?;
    Some(Release {
        version: version_of(tag)?,
        url: body.get("html_url").and_then(|v| v.as_str()).filter(|u| u.starts_with("https://"))?.to_string(),
        notes: body.get("body").and_then(|v| v.as_str()).filter(|b| !b.trim().is_empty()).map(str::to_string),
        date: body.get("published_at").and_then(|v| v.as_str()).map(|d| d.chars().take(10).collect()),
    })
}

/// "desktop-v0.2.0" → "0.2.0"; a plain "v1.2.3" is taken too, for tags from before the split. Any
/// other client's tag (`android-v0.4.1`, `core-v0.3.0`) gives `None`.
pub fn version_of(tag: &str) -> Option<String> {
    let tag = tag.trim();
    let rest = match TAG_PREFIXES.iter().find_map(|prefix| tag.strip_prefix(prefix)) {
        Some(rest) => rest,
        // A bare `v1.2.3`: the first tag style this repository used.
        None if tag.starts_with('v') && tag[1..].starts_with(|c: char| c.is_ascii_digit()) => tag,
        None => return None,
    };
    let version = rest.trim_start_matches('v');
    version.chars().next().filter(char::is_ascii_digit)?;
    Some(version.to_string())
}

/// The `version` in `[package]` of the desktop crate on `main` — the app's own manifest, not a list
/// of tags: it says what a fresh build of `main` would call itself.
async fn published_version(client: &reqwest::Client) -> Result<Release, String> {
    let url = format!("https://raw.githubusercontent.com/{REPO}/main/AccordoDesktop/Cargo.toml");
    let text = client.get(&url).send().await.map_err(|e| format!("Can't reach GitHub: {e}"))?.error_for_status().map_err(|e| format!("Can't read the manifest: {e}"))?.text().await.map_err(|e| e.to_string())?;
    let version = package_version(&text).ok_or("the manifest on main has no version")?;
    Ok(Release { version, url: format!("https://github.com/{REPO}"), notes: None, date: None })
}

/// `version = "1.2.3"` from the `[package]` section — dependency versions are a different section
/// and are ignored (they are also written `foo = { version = "…" }`, not bare).
pub fn package_version(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = line.strip_prefix("version") {
            let rest = rest.trim_start().strip_prefix('=')?.trim();
            return Some(rest.trim_matches(|c| c == '"' || c == '\'').trim_start_matches('v').to_string());
        }
    }
    None
}

/// Is `latest` newer than `current`? A plain x.y.z comparison, prereleases (`0.2.0-beta`) sorted
/// below their release, which is what decides "a new version is out" here.
pub fn newer(current: &str, latest: &str) -> bool {
    let a = parts(current);
    let b = parts(latest);
    for i in 0..3 {
        if b.0[i] != a.0[i] {
            return b.0[i] > a.0[i];
        }
    }
    // Same numbers: a release beats a prerelease of it; two prereleases just say "not newer".
    a.1.is_some() && b.1.is_none()
}

fn parts(text: &str) -> ([u64; 3], Option<String>) {
    let text = text.trim().trim_start_matches('v');
    let (numbers, pre) = match text.split_once('-') {
        Some((n, p)) => (n, Some(p.to_string())),
        None => (text, None),
    };
    let mut out = [0u64; 3];
    for (i, piece) in numbers.split('.').take(3).enumerate() {
        out[i] = piece.parse().unwrap_or(0);
    }
    (out, pre)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_version_is_recognised() {
        assert!(newer("0.1.0", "0.2.0"));
        assert!(newer("0.1.0", "1.0.0"));
        assert!(newer("0.9.9", "0.10.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.2.0", "0.1.9"), "an older release is not an update");
        assert!(newer("0.2.0-beta", "0.2.0"), "the release beats its own beta");
        assert!(!newer("0.2.0", "0.2.0-beta"));
        assert!(newer("v1.0.0", "v1.0.1"), "tags may carry a v");
    }

    #[test]
    fn the_package_version_is_read_not_a_dependency_one() {
        let manifest = r#"
[package]
name = "accordo-native"
version = "0.1.0"
edition = "2021"

[dependencies]
reqwest = { version = "0.12", features = ["json"] }
serde_json = "1"
"#;
        assert_eq!(package_version(manifest).as_deref(), Some("0.1.0"));
        assert_eq!(package_version("[dependencies]\nserde_json = \"1\"\n"), None);
    }

    /// A real `/releases/latest` body (trimmed to the fields used here).
    #[test]
    fn a_release_reply_is_read() {
        let body: serde_json::Value = serde_json::from_str(
            r##"{"tag_name":"desktop-v0.2.0","html_url":"https://github.com/AccordoMe/Accordo/releases/tag/desktop-v0.2.0",
                "published_at":"2026-12-05T10:11:12Z","body":"What's new\n- Solana balances\n- Update check","draft":false,"prerelease":false}"##,
        )
        .unwrap();
        let release = parse_release(&body).expect("our own tag");
        assert_eq!(release.version, "0.2.0", "neither the prefix nor the v is part of the version");
        assert_eq!(release.date.as_deref(), Some("2026-12-05"));
        assert!(release.notes.as_deref().is_some_and(|n| n.contains("Solana balances")));
        assert!(release.url.starts_with("https://github.com/"));
        assert!(newer(super::VERSION, &release.version), "the released one is newer than this build");
    }

    #[test]
    fn another_clients_release_is_not_an_update_for_this_one() {
        assert_eq!(version_of("android-v0.4.1"), None);
        assert_eq!(version_of("core-v0.3.0"), None);
        assert_eq!(version_of("desktop-v0.2.0").as_deref(), Some("0.2.0"));
        assert_eq!(version_of("linux-clients-v0.2.0").as_deref(), Some("0.2.0"), "the older spelling still counts");
        assert_eq!(version_of("v1.2.3").as_deref(), Some("1.2.3"), "a tag from before the split");
        assert_eq!(version_of("desktop-vnext"), None, "no number, no version");
    }

    /// The whole point of filtering: an Android release newer than ours must not be offered.
    #[test]
    fn the_first_release_of_this_client_is_picked() {
        let list: Vec<serde_json::Value> = serde_json::from_str(
            r##"[
                {"tag_name":"android-v0.9.0","html_url":"https://github.com/x/android","draft":false,"prerelease":false},
                {"tag_name":"desktop-v0.3.0-beta","html_url":"https://github.com/x/beta","draft":false,"prerelease":true},
                {"tag_name":"desktop-v0.2.0","html_url":"https://github.com/x/ours","draft":false,"prerelease":false},
                {"tag_name":"desktop-v0.1.0","html_url":"https://github.com/x/old","draft":false,"prerelease":false}
            ]"##,
        )
        .unwrap();
        let picked = pick_release(&list).expect("our newest published release");
        assert_eq!(picked.version, "0.2.0");
        assert_eq!(picked.url, "https://github.com/x/ours");

        // A draft is not published, so it must not be offered either.
        let only_draft: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"tag_name":"desktop-v9.0.0","html_url":"https://github.com/x/d","draft":true,"prerelease":false}]"#,
        )
        .unwrap();
        assert!(pick_release(&only_draft).is_none());
    }

    #[test]
    fn a_release_without_a_tag_is_refused_not_invented() {
        let body: serde_json::Value = serde_json::from_str(r#"{"message":"Not Found"}"#).unwrap();
        assert!(parse_release(&body).is_none());
    }

    /// The real repository, run by hand: `cargo test update -- --ignored`.
    #[tokio::test]
    #[ignore = "talks to GitHub"]
    async fn github_answers_with_a_version() {
        let release = check().await.expect("GitHub answers");
        assert!(!release.version.is_empty());
        assert!(release.version.chars().next().is_some_and(|c| c.is_ascii_digit()), "a bare number, not a tag: {}", release.version);
        println!("latest on {}: {} ({}) → {}", REPO, release.version, release.date.as_deref().unwrap_or("no date"), release.url);
    }
}
