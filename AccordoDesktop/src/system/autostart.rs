// SPDX-License-Identifier: GPL-3.0-or-later
//! "Start with the computer": an XDG autostart entry, `<config>/autostart/me.accordo.Accordo.desktop`,
//! launching the app with `--autostart` (it then starts in the tray if that's on — App settings).
//!
//! The same file works in the snap: there `<config>` is the snap's ($SNAP_USER_DATA/.config) and
//! snapd starts the app at login when the app declares `autostart: me.accordo.Accordo.desktop`
//! (snap/snapcraft.yaml) — it runs the snap's own command with the arguments of the Exec line.

use std::path::PathBuf;

/// The flag the entry starts the app with.
pub const FLAG: &str = "--autostart";
/// The entry's file name — the snap's `autostart:` names the same.
const FILE: &str = "me.accordo.Accordo.desktop";

fn path() -> Option<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    Some(env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))?.join("autostart").join(FILE))
}

/// What the entry runs: the snap's command (snapd reads only the arguments), an AppImage's file,
/// or this program — quoted as the Desktop Entry spec wants.
fn exec() -> String {
    let program = if std::env::var_os("SNAP").is_some() {
        "accordo".to_string()
    } else {
        std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok()).map(|p| p.display().to_string()).unwrap_or_else(|| "accordo".into())
    };
    let quoted = if program.chars().any(|c| c.is_whitespace() || "\"'\\$`".contains(c)) {
        format!("\"{}\"", program.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`"))
    } else {
        program
    };
    format!("{quoted} {FLAG}")
}

fn entry() -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Accordo\nComment=Encrypted messenger with crypto payments\nExec={}\nIcon={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        exec(),
        crate::APP_ID
    )
}

/// Is the entry there?
pub fn is_on() -> bool {
    cfg!(target_os = "linux") && path().is_some_and(|p| p.exists())
}

/// Puts the entry there (on) or takes it away (off).
pub fn set(on: bool) -> Result<(), String> {
    if !cfg!(target_os = "linux") {
        return Err("Starting with the computer is only set up on Linux for now".into());
    }
    let path = path().ok_or("No home folder to keep the autostart entry in")?;
    if on {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
        }
        std::fs::write(&path, entry()).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't remove {}: {e}", path.display())),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_entry_starts_the_app_with_the_flag() {
        let e = super::entry();
        assert!(e.starts_with("[Desktop Entry]\nType=Application\n"));
        let exec = e.lines().find_map(|l| l.strip_prefix("Exec=")).unwrap();
        assert!(exec.ends_with(" --autostart"), "{exec}");
    }
}
