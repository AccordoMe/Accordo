// SPDX-License-Identifier: GPL-3.0-or-later
//! Which Linux this is, for Accordo's usage numbers (App settings → Privacy → Telemetry): the
//! distribution and its version ("ubuntu 24.04"), the desktop ("GNOME", "KDE"…) and Wayland or
//! X11 — what decides how the tray, shortcuts and hiding the window behave, so what to test on.
//! Coarse on purpose: no kernel, no hardware, no host name; the desktop is one of a fixed list.
//!
//! Inside the snap /etc/os-release is the snap's own base (Ubuntu Core), and the computer's needs
//! the system-observe interface — not asked for: the Snap Store counts snap installs by
//! distribution itself. There the distribution stays out; desktop and display still go.

/// What's sent as X-Accordo-System: "os=ubuntu 24.04; desktop=GNOME; display=wayland", only
/// the parts known. None: nothing known.
pub fn current() -> Option<String> {
    // Elsewhere (a Windows or Mac build): just which one.
    let os = if cfg!(target_os = "linux") { os_release().and_then(|text| distribution(&text)) } else { Some(std::env::consts::OS.to_string()) };
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok().and_then(|d| desktop(&d));
    let display = display(
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
    );
    header(os.as_deref(), desktop, display)
}

fn header(os: Option<&str>, desktop: Option<&str>, display: Option<&str>) -> Option<String> {
    let parts: Vec<String> = [("os", os), ("desktop", desktop), ("display", display)]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| format!("{k}={v}")))
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn os_release() -> Option<String> {
    // The snap's own /etc/os-release is its base's: only the computer's (through hostfs) will do.
    let files: &[&str] = if super::snap::in_snap() {
        &["/var/lib/snapd/hostfs/etc/os-release", "/var/lib/snapd/hostfs/usr/lib/os-release"]
    } else {
        &["/etc/os-release", "/usr/lib/os-release"]
    };
    files.iter().find_map(|f| std::fs::read_to_string(f).ok())
}

/// "ubuntu 24.04" from os-release's ID and VERSION_ID ("arch": rolling, no version). Only
/// letters, digits and `._-`, short — whatever the file says.
fn distribution(os_release: &str) -> Option<String> {
    let field = |key: &str| {
        os_release.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=')).map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
    };
    let clean = |s: &str, max: usize| -> Option<String> {
        let s: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).take(max).collect();
        (!s.is_empty()).then_some(s)
    };
    let id = clean(&field("ID")?.to_ascii_lowercase(), 24)?;
    if id == "ubuntu-core" {
        return None; // a snap's base, not the computer
    }
    Some(match field("VERSION_ID").and_then(|v| clean(&v, 16)) {
        Some(version) => format!("{id} {version}"),
        None => id,
    })
}

/// The desktops told apart; anything else is "other". XDG_CURRENT_DESKTOP is a list
/// ("ubuntu:GNOME", "Budgie:GNOME", "X-Cinnamon"): the first one known wins.
const DESKTOPS: &[(&str, &str)] = &[
    ("gnome", "GNOME"),
    ("kde", "KDE"),
    ("xfce", "XFCE"),
    ("cinnamon", "Cinnamon"),
    ("mate", "MATE"),
    ("lxqt", "LXQt"),
    ("lxde", "LXDE"),
    ("budgie", "Budgie"),
    ("unity", "Unity"),
    ("pantheon", "Pantheon"),
    ("deepin", "Deepin"),
    ("dde", "Deepin"),
    ("cosmic", "COSMIC"),
    ("hyprland", "Hyprland"),
    ("sway", "Sway"),
    ("i3", "i3"),
    ("niri", "niri"),
    ("enlightenment", "Enlightenment"),
];

fn desktop(xdg_current_desktop: &str) -> Option<&'static str> {
    let names: Vec<String> = xdg_current_desktop
        .split(':')
        .map(|n| n.trim().trim_start_matches("X-").to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() {
        return None;
    }
    Some(names.iter().find_map(|n| DESKTOPS.iter().find(|(k, _)| k == n).map(|(_, v)| *v)).unwrap_or("other"))
}

fn display(session_type: Option<&str>, wayland: bool, x11: bool) -> Option<&'static str> {
    match session_type.map(str::trim) {
        Some("wayland") => Some("wayland"),
        Some("x11") => Some("x11"),
        _ if wayland => Some("wayland"),
        _ if x11 => Some("x11"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distributions() {
        assert_eq!(distribution("NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\n").as_deref(), Some("ubuntu 24.04"));
        assert_eq!(distribution("NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling\n").as_deref(), Some("arch"));
        assert_eq!(distribution("ID=fedora\nVERSION_ID=41\n").as_deref(), Some("fedora 41"));
        // Not the ID_LIKE line, and no spaces or odd characters from the file.
        assert_eq!(distribution("ID_LIKE=debian\nID='Linux Mint'\nVERSION_ID=\"22.1; x=1\"\n").as_deref(), Some("linuxmint 22.1x1"));
        assert_eq!(distribution("NAME=\"Ubuntu Core\"\nVERSION_ID=\"24\"\nID=ubuntu-core\n"), None);
        assert_eq!(distribution("NAME=x\n"), None);
    }

    #[test]
    fn desktops() {
        assert_eq!(desktop("ubuntu:GNOME"), Some("GNOME"));
        assert_eq!(desktop("KDE"), Some("KDE"));
        assert_eq!(desktop("Budgie:GNOME"), Some("Budgie"));
        assert_eq!(desktop("X-Cinnamon"), Some("Cinnamon"));
        assert_eq!(desktop("Unity:Unity7:ubuntu"), Some("Unity"));
        assert_eq!(desktop("MyOwnWM"), Some("other"));
        assert_eq!(desktop(""), None);
    }

    #[test]
    fn displays() {
        assert_eq!(display(Some("wayland"), false, true), Some("wayland"));
        assert_eq!(display(Some("x11"), true, true), Some("x11"));
        assert_eq!(display(Some("tty"), true, false), Some("wayland"));
        assert_eq!(display(None, false, true), Some("x11"));
        assert_eq!(display(None, false, false), None);
    }

    #[test]
    fn the_header() {
        assert_eq!(header(Some("ubuntu 24.04"), Some("GNOME"), Some("wayland")).as_deref(), Some("os=ubuntu 24.04; desktop=GNOME; display=wayland"));
        assert_eq!(header(None, Some("KDE"), Some("x11")).as_deref(), Some("desktop=KDE; display=x11"));
        assert_eq!(header(None, None, None), None);
    }
}
