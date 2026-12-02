// SPDX-License-Identifier: GPL-3.0-or-later
//! Inside the snap: what the person still has to allow. A snap gets the microphone, the camera and
//! the secret store only through interfaces, and those three aren't connected on install (the
//! secret store's will be once the Store grants auto-connection). `snapctl is-connected` tells;
//! the app then says the command to run instead of failing with an error about the sound card.

/// Running as the Accordo snap? Not just any $SNAP: a program started from another snap's
/// terminal (VS Code's, say) inherits that snap's variables.
pub fn in_snap() -> bool {
    std::env::var("SNAP_NAME").is_ok_and(|n| n == "accordo")
}

/// This snap's name as installed (`snap connect <name>:<plug>`; "accordo_2" for a second copy).
pub fn name() -> String {
    std::env::var("SNAP_INSTANCE_NAME").ok().filter(|n| in_snap() && !n.is_empty()).unwrap_or_else(|| "accordo".into())
}

/// Is this plug left unconnected? False outside a snap, or when snapctl can't tell.
pub fn not_connected(plug: &str) -> bool {
    if !in_snap() {
        return false;
    }
    match std::process::Command::new("snapctl").args(["is-connected", plug]).output() {
        // 0: connected; 1 with nothing on stderr: not connected (anything else: can't tell).
        Ok(out) => out.status.code() == Some(1) && out.stderr.is_empty(),
        Err(_) => false,
    }
}

/// What to run for these plugs: "sudo snap connect accordo:audio-record".
fn commands(plugs: &[&str]) -> String {
    commands_for(&name(), plugs)
}

fn commands_for(name: &str, plugs: &[&str]) -> String {
    plugs.iter().map(|p| format!("sudo snap connect {name}:{p}")).collect::<Vec<_>>().join(" and ")
}

/// A voice message (or, `video`, a video note) can't be recorded yet: what to say.
pub fn recording_blocked(video: bool) -> Option<String> {
    let mut missing = Vec::new();
    if not_connected("audio-record") {
        missing.push("audio-record");
    }
    if video && not_connected("camera") {
        missing.push("camera");
    }
    let what = match (missing.contains(&"audio-record"), missing.contains(&"camera")) {
        (false, false) => return None,
        (true, true) => "the microphone and the camera",
        (true, false) => "the microphone",
        (false, true) => "the camera",
    };
    Some(format!("Accordo isn't allowed to use {what} yet. Run {} in a terminal, then try again.", commands(&missing)))
}

/// The secret store (sign-in, chat key) isn't allowed yet: what to say, or None.
pub fn secret_store_blocked() -> Option<String> {
    not_connected("password-manager-service").then(|| format!("Accordo isn't allowed to use the system's secret store yet, so it can't remember your sign-in or keep your chat key. Run {} in a terminal, then restart Accordo.", commands(&["password-manager-service"])))
}

#[cfg(test)]
mod tests {
    #[test]
    fn outside_a_snap_nothing_is_missing() {
        if super::in_snap() {
            return;
        }
        assert!(super::recording_blocked(true).is_none());
        assert!(super::secret_store_blocked().is_none());
    }

    #[test]
    fn the_command_names_the_snap() {
        assert_eq!(super::commands_for("accordo", &["audio-record", "camera"]), "sudo snap connect accordo:audio-record and sudo snap connect accordo:camera");
    }
}
