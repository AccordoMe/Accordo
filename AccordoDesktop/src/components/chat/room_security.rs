// SPDX-License-Identifier: GPL-3.0-or-later
//! Room Security (RoomSecurityModal.tsx + RoomMembersKeys.tsx), behind the lock by an encrypted
//! chat's name: what protects it, every member's key fingerprint and how this computer trusts it
//! (accept a changed key, mark one verified, approve someone awaiting approval), the chat key's
//! backup file, the room's link, and rotating the room key.
//!
//! The window only shows and asks; the work is in `pages/chat_page.rs` (`security`) and
//! `pages/room_admin.rs` (approving, rotating).

use iced::widget::{button, column, container, row, scrollable, space, text, Column};
use iced::{Alignment, Color, Fill, Font};

use crate::api::chat::ChatRoomItem;
use crate::app::Message;
use crate::components::file_picker::{PickerMsg, Purpose};
use crate::components::overlay;
use crate::components::ui::{icon, El};
use crate::e2ee::crypto::{fingerprint, short_fingerprint};
use crate::e2ee::rooms::RoomKeys;
use crate::e2ee::trust::KeyTrust;
use crate::icons;
use crate::pages::chat_page::ChatMsg;
use crate::pages::settings_page::SettingsMsg;
use crate::theme::*;

#[derive(Debug, Clone)]
pub enum SecurityMsg {
    Open,
    Close,
    /// Show / hide someone's whole fingerprint.
    Fingerprint(i64),
    /// Take their changed key as the one to trust.
    AcceptKey(i64),
    /// Mark (true) or unmark their key as compared in person.
    Verify(i64, bool),
    /// Approve a member awaiting approval: an owner tag for their key, then the room key.
    Approve(i64),
    CopyLink,
    /// "Rotate Room Key": asks first (true: go ahead, false: never mind).
    Rotate,
    ConfirmRotate(bool),
}

/// The window's scroll (to put it somewhere from outside).
pub const SCROLL_ID: &str = "room-security";

pub struct State {
    pub room_key: String,
    expanded: Option<i64>,
    confirm_rotate: bool,
}

impl State {
    pub fn new(room_key: String) -> Self {
        Self { room_key, expanded: None, confirm_rotate: false }
    }

    pub fn toggle(&mut self, id: i64) {
        self.expanded = if self.expanded == Some(id) { None } else { Some(id) };
    }

    pub fn ask_rotate(&mut self, ask: bool) {
        self.confirm_rotate = ask;
    }
}

/// What the window shows, read from the chat's state.
pub struct View<'a> {
    pub st: &'a State,
    pub room: &'a ChatRoomItem,
    pub me: i64,
    /// This computer's chat key (the fingerprint shown as yours).
    pub my_key: Option<&'a str>,
    pub keys: &'a RoomKeys,
    pub pending: &'a [i64],
    /// This computer holds the room key, so it can approve someone (hand it on).
    pub can_approve: bool,
    /// May rotate the key (manage_keys).
    pub can_rotate: bool,
    /// A key change for this room is on its way.
    pub rotating: bool,
}

fn msg(m: SecurityMsg) -> Message {
    Message::Chat(ChatMsg::Security(m))
}

fn green_button(_: &iced::Theme, status: button::Status) -> button::Style {
    let bg = if matches!(status, button::Status::Hovered | button::Status::Pressed) { hex(0x059669) } else { hex(0x10b981) };
    button::Style { background: Some(bg.into()), text_color: Color::WHITE, border: border(Color::TRANSPARENT, 0.0, 10.0), ..Default::default() }
}

/// A small action under a member (Accept new key, Approve access, Mark as verified).
fn action<'a>(label: &'a str, color: Color, on: Option<Message>) -> El<'a> {
    button(text(label).size(11).font(BOLD).color(color))
        .padding([5, 10])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Color { a: if hovered { 0.2 } else { 0.1 }, ..color }.into()),
                text_color: color,
                border: border(Color { a: 0.35, ..color }, 1.0, 7.0),
                ..Default::default()
            }
        })
        .on_press_maybe(on)
        .into()
}

fn chip<'a>(handle: iced::widget::svg::Handle, label: &'a str, color: Color, alpha: f32) -> El<'a> {
    container(row![icon(handle, 11, color), text(label).size(10.5).font(BOLD).color(color)].spacing(4).align_y(Alignment::Center))
        .padding([3, 8])
        .style(boxed(Color { a: alpha, ..color }, Color::TRANSPARENT, 6.0))
        .into()
}

fn fact<'a>(label: &'a str, value: String, color: Color, mono: bool) -> El<'a> {
    row![
        text(label).size(12).color(TEXT_SECONDARY),
        space().width(Fill),
        text(value).size(12).font(if mono { Font { weight: iced::font::Weight::Bold, ..Font::MONOSPACE } } else { BOLD }).color(color),
    ]
    .align_y(Alignment::Center)
    .into()
}

fn heading<'a>(handle: iced::widget::svg::Handle, label: &'a str) -> El<'a> {
    row![icon(handle, 13, INDIGO_SOFT), text(label).size(11).font(BOLD).color(INDIGO_SOFT)].spacing(5).align_y(Alignment::Center).into()
}

fn note<'a>(s: String, color: Color) -> El<'a> {
    text(s).size(11).color(color).line_height(1.4).into()
}

/// One member: name, fingerprint, how this computer trusts their key, and what can be done.
fn member<'a>(v: &View<'a>, m: &'a crate::api::chat::UserInfo) -> El<'a> {
    let me = m.id == v.me;
    let name = if m.display_name.is_empty() { m.username.as_str() } else { m.display_name.as_str() };
    let their_key = m.e2ee_public_key.as_deref().filter(|k| !k.is_empty());
    let shown_key = if me { v.my_key.or(their_key) } else { their_key };
    let fp = shown_key.map(fingerprint);
    let trust = their_key.and_then(|k| v.keys.trust_of(m.id, k));
    let changed = !me && their_key.is_some() && (v.keys.is_changed(m.id) || trust == Some(KeyTrust::Changed));
    let pending = v.pending.contains(&m.id);

    let chip = if me {
        chip(icons::user(), "You", INDIGO_SOFT, 0.14)
    } else if their_key.is_none() {
        chip(icons::clock(), "No key yet", MUTED, 0.12)
    } else if changed {
        chip(icons::shield_alert(), "Key changed", DANGER_TEXT, 0.14)
    } else if pending {
        chip(icons::clock(), "Awaiting approval", AMBER_TEXT, 0.14)
    } else if trust == Some(KeyTrust::Verified) {
        chip(icons::circle_check(), "Verified", GREEN, 0.14)
    } else if trust.is_some() {
        chip(icons::shield_check(), "Trusted", hex(0x6ee7b7), 0.08)
    } else {
        chip(icons::clock(), "Not seen yet", MUTED, 0.12)
    };

    let mut who = column![text(name.to_string()).size(12.5).font(SEMIBOLD).color(Color::WHITE)].spacing(2);
    if let Some(fp) = &fp {
        who = who.push(
            button(text(format!("{} …", short_fingerprint(fp))).size(11).font(Font::MONOSPACE).color(INDIGO_ICON))
                .padding(0)
                .style(link_button)
                .on_press(msg(SecurityMsg::Fingerprint(m.id))),
        );
    }
    let mut col = column![row![container(who).width(Fill), chip].spacing(8).align_y(Alignment::Center)].spacing(6);
    if let (Some(fp), true) = (&fp, v.st.expanded == Some(m.id)) {
        col = col.push(container(text(fp.clone()).size(11).font(Font::MONOSPACE).color(hex(0xe2e8f0)).line_height(1.6)).width(Fill).padding([6, 8]).style(boxed(hex(0x0b0c12), Color::TRANSPARENT, 6.0)));
    }
    if changed {
        col = col.push(note(format!("{name}'s security key is different from the one this computer trusted. This happens when they reset keys or use a new device — or if someone is intercepting. Confirm with them before accepting."), hex(0xfca5a5)));
    } else if pending {
        col = col.push(note("Their admission couldn't be verified cryptographically (e.g. added before this check existed, or joined without the full invite link). Approve only if you expect them here.".into(), hex(0xfcd34d)));
    }
    if !me && their_key.is_some() {
        let mut actions = row![].spacing(6);
        if changed {
            actions = actions.push(action("Accept new key", DANGER_TEXT, Some(msg(SecurityMsg::AcceptKey(m.id)))));
        }
        if pending && !changed && v.can_approve {
            actions = actions.push(action("Approve access", AMBER_TEXT, Some(msg(SecurityMsg::Approve(m.id)))));
        }
        if let (Some(t), false) = (trust, changed) {
            let verified = t == KeyTrust::Verified;
            actions = actions.push(action(if verified { "Unmark verified" } else { "Mark as verified" }, MUTED, Some(msg(SecurityMsg::Verify(m.id, !verified)))));
        }
        col = col.push(actions);
    }
    column![container(space().width(Fill).height(1)).style(rule), col].spacing(8).into()
}

pub fn view<'a>(v: View<'a>) -> El<'a> {
    let room = v.room;
    let header = row![
        container(icon(icons::shield_check(), 20, GREEN)).width(36).height(36).center_x(36).center_y(36).style(boxed(rgba(0x10b981, 0.15), Color::TRANSPARENT, 10.0)),
        column![
            text("End-to-end encrypted").size(16).font(BOLD).color(Color::WHITE),
            text("Only members can read these messages").size(11).font(SEMIBOLD).color(GREEN),
        ]
        .spacing(1),
        space().width(Fill),
        button(icon(icons::x(), 18, MUTED)).padding(4).style(ghost(6.0, rgba(0xffffff, 0.06))).on_press(msg(SecurityMsg::Close)),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let cipher = room.settings.as_ref().and_then(|s| s.get("e2ee_cipher")).and_then(|c| c.as_str()).unwrap_or("AES-256-GCM").to_uppercase();
    let id: String = room.room_key.chars().take(16).collect();
    let facts = container(
        column![
            fact("Symmetric Cipher", cipher, Color::WHITE, true),
            fact("Key Exchange Protocol", "ECDH (P-256)".into(), Color::WHITE, true),
            fact("Accordo server", "Stores ciphertext only".into(), GREEN, false),
            fact("Room Key", format!("{id}..."), INDIGO_ICON, true),
        ]
        .spacing(10),
    )
    .padding([14, 16])
    .style(boxed(rgba(0xffffff, 0.03), Color::TRANSPARENT, 12.0));

    let about = row![
        icon(icons::lock(), 12, MUTED),
        text("Messages, invoices, and cheque passwords in this room are encrypted and decrypted locally on your device. The Accordo server only relays encrypted ciphertext and cannot read the content.").size(12).color(MUTED).line_height(1.45).width(Fill),
    ]
    .spacing(6);

    let mut body = Column::new().spacing(16).push(facts).push(about);

    if room.chat_type != "public" && !room.allowed_users.is_empty() {
        let mut members = column![
            heading(icons::key_round(), "MEMBERS & SECURITY KEYS"),
            note("Compare fingerprints with each person over another channel. The room key is only shared with keys this device trusts.".into(), MUTED),
        ]
        .spacing(10);
        let mut sorted: Vec<_> = room.allowed_users.iter().filter(|u| room.allowed_user_ids.contains(&u.id)).collect();
        sorted.sort_by_key(|u| u.id != v.me);
        for m in sorted {
            members = members.push(member(&v, m));
        }
        body = body.push(container(members).width(Fill).padding([12, 14]).style(boxed(rgba(0xffffff, 0.03), Color::TRANSPARENT, 12.0)));
    }

    let backup = column![
        heading(icons::key(), "E2EE KEYPAIR BACKUP & RESTORE"),
        note("Save your chat key to a file, to restore it on another computer or after reinstalling. It's the key itself — keep the file private.".into(), MUTED),
        row![
            button(row![icon(icons::download(), 12, INDIGO_SOFT), text("Backup Keys (.json)").size(11).font(BOLD).color(INDIGO_SOFT)].spacing(5).align_y(Alignment::Center))
                .width(Fill)
                .padding([7, 10])
                .style(outline_indigo)
                .on_press(Message::Settings(SettingsMsg::DownloadKeyFile)),
            button(row![icon(icons::upload(), 12, hex(0xe2e8f0)), text("Restore Keys").size(11).font(BOLD).color(hex(0xe2e8f0))].spacing(5).align_y(Alignment::Center))
                .width(Fill)
                .padding([7, 10])
                .style(tone_button(Tone::Dark))
                .on_press(Message::Picker(PickerMsg::Open(Purpose::ChatKeyFile))),
        ]
        .spacing(6),
    ]
    .spacing(8);
    body = body.push(container(backup).width(Fill).padding([12, 14]).style(boxed(rgba(0x6366f1, 0.05), rgba(0x6366f1, 0.3), 12.0)));

    body = body.push(
        button(container(row![icon(icons::copy(), 13, Color::WHITE), text("Copy Secure Room Link").size(12).font(BOLD).color(Color::WHITE)].spacing(6).align_y(Alignment::Center)).center_x(Fill))
            .width(Fill)
            .padding([10, 14])
            .style(green_button)
            .on_press(msg(SecurityMsg::CopyLink)),
    );

    if v.can_rotate {
        if v.st.confirm_rotate && !v.rotating {
            body = body.push(
                container(
                    column![
                        note("Make a new key for this chat? Current members keep reading the history. Anyone no longer in the chat can't read what's sent from now on, and members awaiting approval only get it once approved.".into(), hex(0xfca5a5)),
                        row![
                            button(text("Rotate the key").size(12).font(BOLD)).padding([8, 14]).style(tone_button(Tone::Danger)).on_press(msg(SecurityMsg::ConfirmRotate(true))),
                            button(text("Cancel").size(12).font(BOLD)).padding([8, 14]).style(tone_button(Tone::Dark)).on_press(msg(SecurityMsg::ConfirmRotate(false))),
                        ]
                        .spacing(8),
                    ]
                    .spacing(10),
                )
                .padding([12, 14])
                .style(boxed(rgba(0xef4444, 0.06), rgba(0xef4444, 0.3), 10.0)),
            );
        } else {
            body = body.push(
                button(container(row![icon(icons::refresh_cw(), 13, DANGER_TEXT), text(if v.rotating { "Rotating the key…" } else { "Rotate Room Key" }).size(12).font(BOLD).color(DANGER_TEXT)].spacing(6).align_y(Alignment::Center)).center_x(Fill))
                    .width(Fill)
                    .padding([10, 14])
                    .style(tone_button(Tone::Danger))
                    .on_press_maybe((!v.rotating).then(|| msg(SecurityMsg::Rotate))),
            );
        }
    }

    let card = container(column![container(header).padding(iced::Padding { top: 22.0, right: 22.0, bottom: 14.0, left: 22.0 }), scrollable(container(body).padding(iced::Padding { top: 2.0, right: 22.0, bottom: 22.0, left: 22.0 })).id(SCROLL_ID).height(iced::Length::Shrink).style(thin_scroll)])
        .width(440)
        .max_height(680)
        .style(|t| container::Style { border: border(rgba(0x10b981, 0.35), 1.0, 18.0), ..modal(t) });
    overlay::modal(card, msg(SecurityMsg::Close))
}
