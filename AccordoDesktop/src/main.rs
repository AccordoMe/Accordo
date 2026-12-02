// SPDX-License-Identifier: GPL-3.0-or-later
//! Accordo — native desktop client (prototype). Pure Rust UI on iced: no WebView.
//! Talks to the real API: sign-in (remembered in the OS credential store), the chat (live over
//! the socket), settings.

// Windows: a window app, no console beside it (release builds; a debug build keeps it for the logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// The API client and the E2EE primitives live in the shared core (`../accordo-core`), so the same
// code drives the desktop client and the Android app. Re-exported under the old name: every
// `crate::api::…` path in this crate keeps working.
pub use accordo_core::api;

mod app;
mod avatars;
mod chain_rpc;
mod components;
#[cfg(feature = "dev-screenshot")]
mod dev;
mod devtools;
mod e2ee;
mod evm;
mod flows;
mod hotkeys;
mod icons;
mod media;
mod module_host;
mod modules;
mod sol;
mod update;
mod wallets;
mod pages;
mod player;
mod recorder;
mod store;
mod system;
mod theme;
mod usage;

use iced::{window, Size};

/// The app's id on Linux: Wayland's app_id / X11's WM_CLASS. Matches the desktop entry
/// (assets/linux/me.accordo.Accordo.desktop), so the panel shows the Accordo icon and groups windows.
pub const APP_ID: &str = "me.accordo.Accordo";

/// The window icon (the panel's, Alt+Tab's): the logo, decoded once.
pub fn window_icon() -> Option<window::Icon> {
    let img = image::load_from_memory_with_format(include_bytes!("../assets/accordo-icon-192.png"), image::ImageFormat::Png).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    window::icon::from_rgba(img.into_raw(), w, h).ok()
}

/// `ACCORDO_TILE=left|right` (scripts/dev-two.sh): the main window takes that half of its screen,
/// so two test windows sit side by side. Wayland doesn't let an app place its own window — the
/// script runs them through XWayland for this; elsewhere the size still applies.
pub(crate) fn tile(id: window::Id) -> iced::Task<app::Message> {
    let side = match std::env::var("ACCORDO_TILE").as_deref() {
        Ok("left") => 0.0,
        Ok("right") => 1.0,
        _ => return iced::Task::none(),
    };
    window::monitor_size(id).then(move |screen| {
        let Some(screen) = screen else { return iced::Task::none() };
        let width = (screen.width / 2.0).max(960.0);
        let x = side * (screen.width - width).max(0.0);
        iced::Task::batch([window::resize(id, Size::new(width, screen.height)), window::move_to(id, iced::Point::new(x, 0.0))])
    })
}

/// Window settings every window of the app shares: its id and icon.
pub fn window_base() -> window::Settings {
    window::Settings {
        icon: window_icon(),
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific { application_id: APP_ID.into(), ..Default::default() },
        ..Default::default()
    }
}

/// The main window: every opening of it — at start, and again from the tray (app/system.rs).
pub fn main_window_settings() -> window::Settings {
    let size = Size::new(1400.0, 880.0);
    // Screenshots of long pages: ACCORDO_SIZE=1400x2000.
    #[cfg(feature = "dev-screenshot")]
    let size = std::env::var("ACCORDO_SIZE")
        .ok()
        .and_then(|v| v.split_once('x').and_then(|(w, h)| Some(Size::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(size);
    window::Settings {
        size,
        min_size: Some(Size::new(960.0, 600.0)),
        position: window::Position::Centered,
        // Frameless, like the Tauri shell: the dark top bar is the title bar.
        decorations: false,
        ..window_base()
    }
}

use app::App;

pub fn main() -> iced::Result {
    // Release builds on Linux, before any secret is in memory: no other program of this user can
    // attach to the app or read its memory (the unlocked wallet keys, the chat key), whatever
    // ptrace_scope says, and a crash leaves no core dump — as ssh-agent and gpg-agent do. Debug
    // builds stay debuggable.
    #[cfg(all(target_os = "linux", not(debug_assertions)))]
    // SAFETY: prctl with PR_SET_DUMPABLE only changes this process's flag.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    devtools::log_layer::init();
    // Started with the computer (system/autostart.rs): maybe straight into the tray.
    let autostarted = std::env::args().any(|a| a == system::autostart::FLAG);
    // Already running (in the tray, say)? It shows its window; this copy is done. Screenshot runs
    // are copies of their own.
    #[cfg(feature = "dev-screenshot")]
    let solo = std::env::var_os("ACCORDO_SCREENSHOT").is_some();
    #[cfg(not(feature = "dev-screenshot"))]
    let solo = false;
    if !solo && system::instance::claim() == system::instance::Start::Handed {
        tracing::info!("Accordo is already running: showing its window");
        return Ok(());
    }
    // The core reports its requests and socket frames into this panel (logcat on a phone).
    devtools::install();
    // Sessions and chat keys go to the OS credential store (the phone uses its Keystore).
    store::secrets::install();
    // UI scale, Developer mode, the accounts on this computer… (the web keeps the same in localStorage).
    let store = store::app_store::AppStore::load();
    // Who's calling (the server names sessions and counts activity by it), and the country if
    // that's shared — before the first request.
    let install = if system::snap::in_snap() {
        Some("snap")
    } else if std::env::var_os("APPIMAGE").is_some() {
        Some("appimage")
    } else if cfg!(debug_assertions) {
        Some("dev")
    } else {
        None
    };
    api::client::set_client("AccordoDesktop", env!("CARGO_PKG_VERSION"), install);
    api::client::set_country(store.share_country.then(system::country::current).flatten());
    api::client::set_system_info(store.share_system.then(system::platform::current).flatten());
    // Read before the window opens: the open account's remembered sign-in goes straight to the app.
    let previous = store.active_account.as_deref().and_then(|k| store.account(k)).map(|a| a.previous_key());
    let saved = api::session_store::load(store.active_account.as_deref(), previous.as_deref());
    // Screenshot runs with a demo user don't touch the real saved session.
    #[cfg(feature = "dev-screenshot")]
    let saved = saved.filter(|_| std::env::var_os("ACCORDO_DEMO_USER").is_none());
    // A daemon, not a one-window application: the developer tools open in a window of their own
    // (F12), and the main window can close while the app runs on in the tray (app/system.rs).
    let mut application = iced::daemon(
        move || {
            let (mut app, boot) = App::new(saved.clone(), store.clone());
            // Started with the computer, with "start in the tray" on: no window until it's asked
            // for (if there's no tray after all, TrayReady opens it).
            let hidden = autostarted && app.store.tray && app.store.start_hidden;
            let open = if hidden { iced::Task::none() } else { app.open_main_window() };
            let tray = app.start_tray();
            (app, iced::Task::batch([open, boot, tray]))
        },
        // After every update: load the avatars the views asked for…
        |app: &mut App, m| {
            let task = app.update(m);
            let api = app.session.as_ref().map(crate::api::auth::Session::api);
            // …and the balances a form on screen is missing (app/holdings.rs)…
            let holdings = app.pump_holdings();
            // …and the chat windows and the app's windows kept in step (app/chat_windows.rs)…
            let settle = app.settle();
            // …and the tray's unread dot.
            if app.tray_up {
                system::tray::set_unread(if app.session.is_some() { pages::chat_page::unread_total(&app.chat) } else { 0 });
            }
            iced::Task::batch([task, avatars::pump(api.as_ref()), holdings, settle])
        },
        App::view_window,
    )
    .scale_factor(|app: &App, _| app.store.ui_scale.clamp(0.5, 3.0))
    .title(App::title)
    .subscription(App::subscription)
    .default_font(theme::INTER)
    .style(|_, _| iced::theme::Style { background_color: theme::BG_DARK, text_color: theme::TEXT });
    for font in theme::FONTS {
        application = application.font(font);
    }
    application.run()
}
