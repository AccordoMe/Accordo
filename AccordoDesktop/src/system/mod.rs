// SPDX-License-Identifier: GPL-3.0-or-later
//! Living on the desktop: the icon in the system tray, notifications, starting with the session,
//! and one running copy of the app. Linux's ways of doing these (StatusNotifierItem and
//! org.freedesktop.Notifications over D-Bus, XDG autostart, a Unix socket); elsewhere no-ops.
//!
//! What happens outside the app's windows — a click on the tray icon or on a notification, the
//! app launched again — comes back as an [`Event`] through one channel, which the app reads in a
//! subscription (`App::subscription`).

pub mod autostart;
pub mod country;
pub mod instance;
pub mod notify;
pub mod platform;
pub mod snap;
pub mod tray;

use std::sync::{LazyLock, Mutex};

use iced::futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use iced::futures::Stream;

#[derive(Debug, Clone)]
pub enum Event {
    /// Bring the main window back: the tray icon or its "Open Accordo", the app launched again.
    Show,
    /// A notification was clicked: the main window, with this chat open.
    OpenRoom(String),
    /// "Quit Accordo" in the tray's menu.
    Quit,
    /// The tray icon is up (true), or this desktop shows none (false).
    TrayReady(bool),
}

type Channel = (UnboundedSender<Event>, Mutex<Option<UnboundedReceiver<Event>>>);

/// Events wait here until the app's subscription reads them (one sent before it starts isn't lost).
static CHANNEL: LazyLock<Channel> = LazyLock::new(|| {
    let (tx, rx) = unbounded();
    (tx, Mutex::new(Some(rx)))
});

pub fn send(event: Event) {
    let _ = CHANNEL.0.unbounded_send(event);
}

/// The events, for the app's subscription (it runs for the app's whole life: taken once).
pub fn events() -> impl Stream<Item = Event> {
    use iced::futures::StreamExt;
    match CHANNEL.1.lock().ok().and_then(|mut r| r.take()) {
        Some(rx) => rx.boxed(),
        None => iced::futures::stream::empty().boxed(),
    }
}
