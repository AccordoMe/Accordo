// SPDX-License-Identifier: GPL-3.0-or-later
//! One running copy of the app (per profile). With the tray the app keeps running after its window
//! is closed; launching it again from the menu must bring that window back, not start a second
//! copy (two sockets, two writers of state.json). The first copy listens on a Unix socket in the
//! user's runtime folder; a later launch finds it there, says "show", and quits.

/// What this launch should do.
#[derive(Debug, PartialEq, Eq)]
pub enum Start {
    /// It's the only copy: carry on (and listen for later launches).
    First,
    /// Another copy runs and was asked to show its window: this one quits.
    Handed,
}

#[cfg(unix)]
mod imp {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    use super::Start;
    use crate::system::{send, Event};

    /// `$XDG_RUNTIME_DIR/accordo[-profile].sock` — the user's own, private folder (the snap's
    /// is its own one inside it); without it, the config folder.
    fn path() -> Option<PathBuf> {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let dir = env("XDG_RUNTIME_DIR").or_else(crate::api::client::config_dir)?;
        let name = match crate::api::client::profile() {
            Some(p) => format!("accordo-{p}.sock"),
            None => "accordo.sock".into(),
        };
        Some(dir.join(name))
    }

    fn serve(listener: UnixListener) {
        let spawned = std::thread::Builder::new().name("instance".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                if BufReader::new(stream).read_line(&mut line).is_ok() && line.trim() == "show" {
                    tracing::info!("instance: launched again — showing the window");
                    send(Event::Show);
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("instance: {e}");
        }
    }

    fn listen(path: &PathBuf) -> std::io::Result<UnixListener> {
        let listener = UnixListener::bind(path)?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(listener)
    }

    pub fn claim() -> Start {
        let Some(path) = path() else { return Start::First };
        match listen(&path) {
            Ok(l) => serve(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                // Someone's there — or a socket left by a copy that crashed.
                if let Ok(mut other) = UnixStream::connect(&path) {
                    if other.write_all(b"show\n").is_ok() {
                        return Start::Handed;
                    }
                }
                let _ = std::fs::remove_file(&path);
                match listen(&path) {
                    Ok(l) => serve(l),
                    Err(e) => tracing::warn!("instance: can't listen on {}: {e}", path.display()),
                }
            }
            Err(e) => tracing::warn!("instance: can't listen on {}: {e}", path.display()),
        }
        Start::First
    }
}

#[cfg(not(unix))]
mod imp {
    pub fn claim() -> super::Start {
        super::Start::First
    }
}

/// Before the window opens: is another copy running? Then it was asked to show itself.
pub fn claim() -> Start {
    imp::claim()
}
