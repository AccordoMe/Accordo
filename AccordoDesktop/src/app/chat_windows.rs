// SPDX-License-Identifier: GPL-3.0-or-later
//! Chats in windows of their own (the header's window button), like the developer tools' window.
//!
//! The chat's data is one for every window (`chat_page::State`); what a window shows of it — the
//! open chat, the draft, a reply, menus, panels — is a `ChatView`. The main window's lives in the
//! State; each chat window keeps its own here. To handle a chat window's message, its view is
//! swapped into the State, the same chat code runs, and it's swapped back out — so everything the
//! main window does works in a chat window too.
//!
//! What a chat window sends is marked with its id: its chat messages come as
//! `Message::ChatWindow`, anything else as `Message::InWindow` (and so do the messages of what
//! they start — a request's answer, the file picker). While one of those is handled, `origin`
//! says which window it's for: a file picked, an attached cheque, a payment's review go to that
//! window's chat and show in that window.
//!
//! Responsible for: those windows' life (open, route, draw, close). Not here: the chat itself
//! (`pages/chat_page.rs`), the main window (`system.rs`, `windows.rs`).

use super::*;
use crate::pages::chat_page::ChatView;

/// A chat window's size: a column of a chat.
const SIZE: iced::Size = iced::Size::new(560.0, 760.0);

/// What a chat window's widgets send, marked with the window.
pub(super) fn mark(id: window::Id, m: Message) -> Message {
    match m {
        Message::Chat(c) => Message::ChatWindow(id, c),
        Message::ChatWindow(..) | Message::InWindow(..) | Message::None => m,
        other => Message::InWindow(id, Box::new(other)),
    }
}

impl App {
    /// Is this one of the chat windows?
    pub fn is_chat_window(&self, id: window::Id) -> bool {
        self.chat_windows.contains_key(&id)
    }

    /// A chat message for the window being handled now (`origin`), or the main window's.
    pub(super) fn to_chat(&self, m: chat_page::ChatMsg) -> Message {
        match self.origin.filter(|id| self.is_chat_window(*id)) {
            Some(id) => Message::ChatWindow(id, m),
            None => Message::Chat(m),
        }
    }

    /// Opens this chat in a window of its own (or brings its window to the front).
    pub(super) fn pop_out(&mut self, room_key: String) -> Task<Message> {
        if let Some(id) = self.chat_windows.iter().find(|(_, v)| v.selected.as_deref() == Some(room_key.as_str())).map(|(id, _)| *id) {
            return window::gain_focus(id);
        }
        if self.chat.rooms.get(&room_key).is_none() {
            return Task::none();
        }
        self.chat_window_seq += 1;
        let settings = window::Settings {
            size: SIZE,
            min_size: Some(iced::Size::new(400.0, 420.0)),
            position: window::Position::Centered,
            ..crate::window_base()
        };
        let (id, open) = window::open(settings);
        self.chat_windows.insert(id, ChatView::window(self.chat_window_seq, room_key.clone()));
        self.chat.shown_elsewhere.insert(room_key.clone());
        tracing::info!("chat window: {room_key} in a window of its own");
        // Its feed (if it isn't loaded yet), read state, key, the composer's focus: as opening it.
        Task::batch([open.discard(), Task::done(Message::ChatWindow(id, chat_page::ChatMsg::OpenRoom(room_key)))])
    }

    /// A chat window's message: its view swapped in, the chat code run, swapped back out.
    pub(super) fn chat_window_update(&mut self, id: window::Id, msg: chat_page::ChatMsg) -> Task<Message> {
        let Some(mut view) = self.chat_windows.remove(&id) else { return Task::none() };
        std::mem::swap(&mut self.chat.view, &mut view);
        let before = self.origin.replace(id);
        let task = self.update(Message::Chat(msg));
        self.origin = before;
        std::mem::swap(&mut self.chat.view, &mut view);
        // Opening another chat in this window: its own room, read as it comes.
        self.chat_windows.insert(id, view);
        self.sync_shown();
        task.map(move |m| mark(id, m))
    }

    /// Something else a chat window (or what it started) sent: handled as for that window.
    pub(super) fn in_window_update(&mut self, id: window::Id, inner: Message) -> Task<Message> {
        if !self.is_chat_window(id) {
            return self.update(inner); // closed meanwhile: as the main window's
        }
        // Pages open in the main window: bring it up with them.
        let show_main = matches!(inner, Message::Navigate(_)).then(|| self.open_main_window());
        let before = self.origin.replace(id);
        let task = self.update(inner);
        self.origin = before;
        Task::batch([task.map(move |m| mark(id, m)), show_main.unwrap_or_else(Task::none)])
    }

    /// A key in a chat window: Esc (a menu, a panel, the reply…) and Tab; the app's shortcuts
    /// stay the main window's.
    pub(super) fn chat_window_key(&mut self, id: window::Id, key: &Key, m: keyboard::Modifiers, captured: bool) -> Task<Message> {
        match key {
            Key::Named(Named::Escape) => Task::done(Message::ChatWindow(id, chat_page::ChatMsg::Escape)),
            Key::Named(Named::Tab) if !captured => Task::done(Message::Window(WindowMsg::FocusNext(m.shift()))),
            _ => Task::none(),
        }
    }

    /// After each message: the app's windows went back to the main window once they're all
    /// closed; signed out (or switching accounts), the chat windows close — their chats were
    /// that account's.
    pub fn settle(&mut self) -> Task<Message> {
        if self.attach.is_none() && self.time_picker.is_none() && self.tx.is_none() && self.picker.is_none() {
            self.overlay_window = None;
        }
        if self.session.is_none() && !self.chat_windows.is_empty() {
            return self.close_chat_windows();
        }
        Task::none()
    }

    /// The clock's ticks (and the typing clock's) for the chat windows too.
    pub(super) fn tick_chat_windows(&mut self, msg: &chat_page::ChatMsg) -> Task<Message> {
        let ids: Vec<window::Id> = self.chat_windows.keys().copied().collect();
        Task::batch(ids.into_iter().map(|id| self.chat_window_update(id, msg.clone())))
    }

    /// The rooms the chat windows show (what comes in there is read).
    fn sync_shown(&mut self) {
        self.chat.shown_elsewhere = self.chat_windows.values().filter_map(|v| v.selected.clone()).collect();
    }

    /// A chat window was closed.
    pub(super) fn chat_window_closed(&mut self, id: window::Id) {
        if self.chat_windows.remove(&id).is_some() {
            self.sync_shown();
            if self.overlay_window == Some(id) {
                self.overlay_window = None;
            }
        }
    }

    /// Every chat window closed (signing out, another account): their chats aren't this account's.
    pub(super) fn close_chat_windows(&mut self) -> Task<Message> {
        let ids: Vec<window::Id> = self.chat_windows.keys().copied().collect();
        self.chat_windows.clear();
        self.chat.shown_elsewhere.clear();
        self.overlay_window = None;
        Task::batch(ids.into_iter().map(window::close))
    }

    /// Does the app's window (a picker, an attach window, a payment's review) show in this
    /// window? In the chat window that opened it, else in the main one.
    pub fn overlay_here(&self, id: Option<window::Id>) -> bool {
        let at = self.overlay_window.filter(|w| self.is_chat_window(*w));
        at == id
    }

    /// The title of a chat window: the chat's name.
    pub(super) fn chat_window_title(&self, id: window::Id) -> Option<String> {
        let v = self.chat_windows.get(&id)?;
        let me = self.session.as_ref().map(|s| s.user.id).unwrap_or_default();
        let name = v.selected.as_deref().and_then(|k| self.chat.rooms.get(k)).map(|r| crate::components::chat::display::title(r, me)).unwrap_or_else(|| "Chat".into());
        Some(format!("{name} — Accordo"))
    }

    /// What a chat window shows: the chat, the app's windows it opened, toasts, the privacy
    /// screen — everything it sends marked with the window.
    pub(super) fn chat_window_view(&self, id: window::Id) -> Element<'_, Message> {
        let Some(v) = self.chat_windows.get(&id) else { return iced::widget::space().into() };
        let mut layers: Vec<Element<'_, Message>> = vec![chat_page::window_view(&self.chat, v)];
        layers.extend(self.overlays(Some(id)));
        if !self.toasts.is_empty() {
            layers.push(self.toasts.view());
        }
        if self.hidden {
            layers.push(crate::components::privacy_screen::view(self.hidden_locked));
        }
        let content: Element<'_, Message> = iced::widget::Stack::with_children(layers).into();
        content.map(move |m| mark(id, m))
    }

    /// The app's own windows that can be opened from a chat (in the window it was opened from):
    /// the file picker, the attach window, the date & time window, a transaction's review.
    pub(super) fn overlays(&self, here: Option<window::Id>) -> Vec<Element<'_, Message>> {
        let mut layers = Vec::new();
        if !self.overlay_here(here) {
            return layers;
        }
        if let Some(a) = &self.attach {
            layers.push(crate::components::chat::attach_picker::view(a, &self.lists, chrono::Utc::now().timestamp(), self.modules()));
        }
        if let Some(t) = &self.time_picker {
            layers.push(crate::components::time_picker::view(t));
        }
        if let Some(tx) = &self.tx {
            layers.push(crate::components::tx_review::view(tx));
        }
        if let Some(picker) = &self.picker {
            layers.push(crate::components::file_picker::view(picker));
        }
        layers
    }
}
