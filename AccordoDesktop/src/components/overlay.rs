// SPDX-License-Identifier: GPL-3.0-or-later
//! Layers over the page: a centred modal and a right-hand drawer, each on a dimmed backdrop
//! that closes it when clicked.

use iced::alignment::{Horizontal, Vertical};
use iced::widget::{container, mouse_area, opaque};
use iced::{mouse, Fill};

use super::ui::El;
use crate::app::Message;
use crate::theme;

/// A layer that covers what's under it: a click on it sends `on_press`, and the pointer stays on
/// it. iced's Stack gives the layer below the real pointer wherever the layer above reports no
/// mouse interaction, and a plain backdrop reports none. The chat under a window would then
/// light up its messages and show their toolbar (an overlay, so drawn above the window), and its
/// cursor shapes would show through. Every backdrop, dimmed or solid, goes through here.
pub fn cover<'a>(content: impl Into<El<'a>>, on_press: Message) -> El<'a> {
    mouse_area(content).interaction(mouse::Interaction::Idle).on_press(on_press).into()
}

pub fn modal<'a>(content: impl Into<El<'a>>, on_close: Message) -> El<'a> {
    cover(
        container(opaque(content))
            .width(Fill)
            .height(Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .style(theme::backdrop),
        on_close,
    )
}

pub fn drawer<'a>(content: impl Into<El<'a>>, width: f32, on_close: Message) -> El<'a> {
    cover(
        container(opaque(container(content).width(width).height(Fill).style(theme::drawer)))
            .width(Fill)
            .height(Fill)
            .align_x(Horizontal::Right)
            .style(theme::backdrop),
        on_close,
    )
}
