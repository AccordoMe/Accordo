// SPDX-License-Identifier: GPL-3.0-or-later
//! The app on the desktop (src/system/): the main window opened and reopened (from the tray, a
//! notification, the app launched again), running on in the tray once it's closed, quitting, the
//! tray icon turned on and off, and notifications for messages that just came.
//!
//! Responsible for: `Message::System` and the main window's life. Not here: the tray, the
//! notifications and the autostart entry themselves (`src/system/`), the window's own buttons and
//! events (`windows.rs`).

use super::*;
use crate::system::{self, notify, Event};

impl App {
    /// Brings the main window up: the one that's open (out of the taskbar, in front), or a new
    /// one if it was closed to the tray.
    pub fn open_main_window(&mut self) -> Task<Message> {
        if let Some(id) = self.main_window {
            return Task::batch([window::minimize(id, false), window::gain_focus(id)]);
        }
        let (id, open) = window::open(crate::main_window_settings());
        self.main_window = Some(id);
        self.focused = true;
        open.then(crate::tile)
    }

    /// Puts the tray icon up, if it's on (App settings); `TrayReady` says how it went.
    pub fn start_tray(&self) -> Task<Message> {
        // Screenshot runs leave the desktop alone.
        #[cfg(feature = "dev-screenshot")]
        if std::env::var_os("ACCORDO_SCREENSHOT").is_some() {
            return Task::none();
        }
        if !self.store.tray {
            return Task::none();
        }
        Task::perform(system::tray::start(), |up| Message::System(Event::TrayReady(up)))
    }

    /// Leaving for good: what has to go as the app closes, then out.
    pub(super) fn quit(&mut self) -> Task<Message> {
        // A chat key kept "until the app closes" goes now (after a crash: at the next start).
        if let Some((account, _)) = self.chat_key_keep().filter(|(_, k)| k.has_backup && k.lifetime == crate::e2ee::keystore::Lifetime::ThisRun) {
            let _ = crate::e2ee::keystore::delete(&account);
            tracing::info!("chat key: deleted from this computer as the app closes");
        }
        system::tray::stop();
        iced::exit()
    }

    /// The main window was closed: in the tray the app runs on; otherwise it quits.
    pub(super) fn main_window_closed(&mut self) -> Task<Message> {
        self.main_window = None;
        self.focused = false;
        if self.tray_up && self.store.close_to_tray {
            tracing::info!("window closed: Accordo keeps running in the tray");
            return Task::none();
        }
        self.quit()
    }

    /// The tray turned on or off in App settings.
    pub(super) fn tray_switched(&mut self, on: bool) -> Task<Message> {
        if on {
            return self.start_tray();
        }
        system::tray::stop();
        self.tray_up = false;
        Task::none()
    }

    /// What happened outside the windows — see [`Event`].
    pub(super) fn system_update(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Show => return self.open_main_window(),
            Event::OpenRoom(key) => {
                let show = self.open_main_window();
                if self.session.is_none() || self.chat.rooms.get(&key).is_none() {
                    return show; // signed out, or another account open by now
                }
                return Task::batch([show, Task::done(Message::Navigate(Nav::Chat)), Task::done(Message::Chat(chat_page::ChatMsg::OpenRoom(key)))]);
            }
            Event::Quit => return self.quit(),
            Event::TrayReady(up) => {
                self.tray_up = up && self.store.tray;
                // Started in the tray, but this desktop shows none: the window, or nothing at all.
                if !up && self.main_window.is_none() {
                    return self.open_main_window();
                }
            }
        }
        Task::none()
    }

    /// After a socket event: a notification for each message from someone else that just came,
    /// if it's one that alerts (system/notify.rs) and Accordo isn't in front.
    pub(super) fn notify_incoming(&mut self) {
        let incoming = std::mem::take(&mut self.chat.incoming);
        if incoming.is_empty() || !self.store.system_notifications {
            return;
        }
        // In front, it's on screen already (the chat, or its badge in the list).
        if self.main_window.is_some() && self.focused && !self.hidden {
            return;
        }
        let Some(session) = self.session.as_ref() else { return };
        for m in incoming {
            let Some(room) = self.chat.rooms.get(&m.room_key) else { continue };
            let title = crate::components::chat::display::title(room, session.user.id);
            let cx = notify::Context {
                room_title: &title,
                dm: crate::components::chat::display::is_dm(room),
                public: room.chat_type == "public",
                muted: self.chat.prefs.get(&m.room_key).and_then(|p| p.muted) == Some(true),
                me: &session.user.username,
                preview: self.store.notify_preview,
            };
            if let Some((title, body)) = notify::alert_for(&m, &cx) {
                notify::show(notify::Alert { room_key: m.room_key.clone(), title, body, sound: self.store.sounds });
            }
        }
    }
}
