// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop notifications for messages (the web's ChatNotifier): which ones (`alert_for`), and
//! showing one (`show`, org.freedesktop.Notifications through notify-rust) — a click opens its
//! chat. One per chat: the next message there replaces it.
//!
//! Like the web, only direct messages and mentions alert; a muted chat only for a mention, and a
//! public room only for a mention. The text is what this computer decrypted; with "Show message
//! text" off it's just "New message".

/// A message that just came in, as the app sees it (decrypted where it could be).
#[derive(Debug, Clone)]
pub struct Incoming {
    pub room_key: String,
    /// Who sent it (display name, else @username).
    pub sender: String,
    /// Its text ("" when there's none, or it couldn't be opened here).
    pub text: String,
    /// What to say when there's no text: "📷 Photo", "Encrypted message"…
    pub fallback: String,
}

/// The chat it came to, and this account's choices.
pub struct Context<'a> {
    pub room_title: &'a str,
    pub dm: bool,
    pub public: bool,
    pub muted: bool,
    /// This account's @username (a mention of it).
    pub me: &'a str,
    /// "Show message text".
    pub preview: bool,
}

/// Does the text mention @me (any case, as a whole name — `@ann` isn't `@anna`)?
pub fn mentions(text: &str, me: &str) -> bool {
    if me.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let needle = format!("@{}", me.to_lowercase());
    lower.match_indices(&needle).any(|(i, _)| {
        let after = lower[i + needle.len()..].chars().next();
        !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// The notification's title and text for this message, or None: it doesn't alert.
pub fn alert_for(m: &Incoming, cx: &Context) -> Option<(String, String)> {
    let mentioned = mentions(&m.text, cx.me);
    let loud = mentioned || (cx.dm && !cx.muted && !cx.public);
    if !loud {
        return None;
    }
    let title = if cx.dm {
        m.sender.clone()
    } else if mentioned {
        format!("{} mentioned you in {}", m.sender, cx.room_title)
    } else {
        format!("{} in {}", m.sender, cx.room_title)
    };
    let body = if !cx.preview {
        "New message".to_string()
    } else if m.text.trim().is_empty() {
        m.fallback.clone()
    } else {
        let t = m.text.trim();
        match t.char_indices().nth(180) {
            Some((cut, _)) => format!("{}…", &t[..cut]),
            None => t.to_string(),
        }
    };
    Some((title, body))
}

/// One notification to show.
#[derive(Debug, Clone)]
pub struct Alert {
    pub room_key: String,
    pub title: String,
    pub body: String,
    /// "Sounds" on: the desktop plays its message sound with it.
    pub sound: bool,
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{LazyLock, Mutex};

    use notify_rust::{Hint, Notification};

    use super::Alert;
    use crate::system::{send, Event};

    /// Per chat, the notification on screen whose click a thread is waiting for: the next one for
    /// that chat replaces it (same id), and its waiter already listens.
    static SHOWN: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Default::default);

    /// The logo as a file the notification server (outside the snap, too) can read: the cache
    /// folder is the user's own ($XDG_CACHE_HOME — the snap's lies in the home folder).
    fn icon() -> Option<String> {
        static PATH: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
            let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
            let dir = env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache")))?.join("accordo-desktop");
            let path = dir.join("accordo-icon-192.png");
            if !path.exists() {
                std::fs::create_dir_all(&dir).ok()?;
                std::fs::write(&path, include_bytes!("../../assets/accordo-icon-192.png")).ok()?;
            }
            Some(path)
        });
        PATH.as_ref().map(|p| p.display().to_string())
    }

    /// The desktop entry the shell knows the app by: the snap's is `<snap>_<app>.desktop`.
    fn desktop_entry() -> String {
        match std::env::var("SNAP_INSTANCE_NAME") {
            Ok(snap) if !snap.is_empty() => format!("{snap}_accordo"),
            _ => crate::APP_ID.to_string(),
        }
    }

    pub fn show(alert: Alert) {
        let spawned = std::thread::Builder::new().name("notification".into()).spawn(move || {
            let room = alert.room_key.clone();
            let previous = SHOWN.lock().ok().and_then(|s| s.get(&room).copied());
            let mut n = Notification::new();
            n.appname("Accordo").summary(&alert.title).body(&alert.body).hint(Hint::DesktopEntry(desktop_entry())).hint(Hint::Category("im.received".into())).action("default", "Open");
            if let Some(icon) = icon() {
                n.icon(&icon);
            }
            if alert.sound {
                n.hint(Hint::SoundName("message-new-instant".into()));
            }
            if let Some(id) = previous {
                n.id(id);
            }
            let handle = match n.show() {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!("notification: couldn't show it: {e}");
                    return;
                }
            };
            let id = handle.id();
            if previous == Some(id) {
                return; // replaced: the first one's waiter hears its click
            }
            if let Ok(mut s) = SHOWN.lock() {
                s.insert(room.clone(), id);
            }
            handle.wait_for_action(|action| {
                if action == "default" || action == "Open" {
                    send(Event::OpenRoom(room.clone()));
                }
            });
            if let Ok(mut s) = SHOWN.lock() {
                if s.get(&room) == Some(&id) {
                    s.remove(&room);
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("notification: {e}");
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub fn show(_: super::Alert) {}
}

/// Shows it (off the UI thread); a click on it comes back as `Event::OpenRoom`.
pub fn show(alert: Alert) {
    imp::show(alert)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incoming(text: &str) -> Incoming {
        Incoming { room_key: "r".into(), sender: "Alina".into(), text: text.into(), fallback: "📷 Photo".into() }
    }

    fn cx(dm: bool, public: bool, muted: bool, preview: bool) -> Context<'static> {
        Context { room_title: "OTC desk", dm, public, muted, me: "dazay", preview }
    }

    #[test]
    fn mentions_are_whole_names() {
        assert!(mentions("hey @Dazay, look", "dazay"));
        assert!(mentions("@dazay", "dazay"));
        assert!(!mentions("hey @dazay_bot", "dazay"));
        assert!(!mentions("hey @dazayx", "dazay"));
        assert!(!mentions("dazay without the at", "dazay"));
        assert!(!mentions("@someone", ""));
    }

    #[test]
    fn who_alerts() {
        // A DM alerts; muted, only a mention does.
        assert_eq!(alert_for(&incoming("hi"), &cx(true, false, false, true)).unwrap(), ("Alina".into(), "hi".into()));
        assert!(alert_for(&incoming("hi"), &cx(true, false, true, true)).is_none());
        assert!(alert_for(&incoming("hi @dazay"), &cx(true, false, true, true)).is_some());
        // A group or a public room: mentions only.
        assert!(alert_for(&incoming("hi all"), &cx(false, false, false, true)).is_none());
        assert_eq!(alert_for(&incoming("@dazay see this"), &cx(false, true, false, true)).unwrap().0, "Alina mentioned you in OTC desk");
    }

    #[test]
    fn what_it_says() {
        // "Show message text" off: no text at all.
        assert_eq!(alert_for(&incoming("secret plans"), &cx(true, false, false, false)).unwrap().1, "New message");
        // No text (a photo): what it is.
        assert_eq!(alert_for(&incoming(""), &cx(true, false, false, true)).unwrap().1, "📷 Photo");
        // Long text: cut.
        let long = "ы".repeat(300);
        let body = alert_for(&incoming(&long), &cx(true, false, false, true)).unwrap().1;
        assert_eq!(body.chars().count(), 181);
    }
}
