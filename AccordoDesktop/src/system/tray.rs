// SPDX-License-Identifier: GPL-3.0-or-later
//! The icon in the system tray (StatusNotifierItem, ksni): the logo, with a red dot while there's
//! something unread; a click shows the window; its menu opens Accordo or quits it. GNOME shows it
//! with the AppIndicator extension (Ubuntu's default), KDE and XFCE on their own; where there's
//! no tray `start` says so and the app keeps its window instead.
//!
//! In the snap the GNOME extension's plugs already allow it: the bus name
//! `org.kde.StatusNotifierItem-<pid>-<n>` and the `/StatusNotifierItem`, `/MenuBar` paths.

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::{LazyLock, Mutex};

    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{MenuItem, StandardItem};
    use ksni::{Icon, Status, ToolTip};

    use crate::system::{send, Event};

    #[derive(Default)]
    struct AccordoTray {
        unread: u64,
    }

    /// The logo at the sizes panels ask for, ARGB32 as the spec wants; `dot`: with the red dot.
    fn pixmaps(dot: bool) -> Vec<Icon> {
        static PLAIN: LazyLock<Vec<Icon>> = LazyLock::new(|| render(false));
        static DOTTED: LazyLock<Vec<Icon>> = LazyLock::new(|| render(true));
        if dot { DOTTED.clone() } else { PLAIN.clone() }
    }

    fn render(dot: bool) -> Vec<Icon> {
        let Ok(logo) = image::load_from_memory_with_format(include_bytes!("../../assets/accordo-icon-192.png"), image::ImageFormat::Png) else { return Vec::new() };
        [22u32, 32, 48, 64]
            .into_iter()
            .map(|size| {
                let mut img = logo.resize_exact(size, size, image::imageops::FilterType::Lanczos3).into_rgba8();
                if dot {
                    // Bottom-right, a third of the icon across, with a dark ring so it reads on any panel.
                    let r = size as f32 * 0.19;
                    let (cx, cy) = (size as f32 - r - 0.5, size as f32 - r - 0.5);
                    for (x, y, p) in img.enumerate_pixels_mut() {
                        let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                        if d <= r {
                            *p = image::Rgba([0xef, 0x44, 0x44, 0xff]);
                        } else if d <= r + 1.2 {
                            *p = image::Rgba([0x0b, 0x0c, 0x10, 0xff]);
                        }
                    }
                }
                let data = img.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
                Icon { width: size as i32, height: size as i32, data }
            })
            .collect()
    }

    impl ksni::Tray for AccordoTray {
        fn id(&self) -> String {
            crate::APP_ID.into()
        }

        fn title(&self) -> String {
            "Accordo".into()
        }

        fn status(&self) -> Status {
            Status::Active
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            pixmaps(self.unread > 0)
        }

        fn tool_tip(&self) -> ToolTip {
            let description = match self.unread {
                0 => String::new(),
                1 => "1 unread message".into(),
                n => format!("{n} unread messages"),
            };
            ToolTip { title: "Accordo".into(), description, ..Default::default() }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            send(Event::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem { label: "Open Accordo".into(), activate: Box::new(|_: &mut Self| send(Event::Show)), ..Default::default() }.into(),
                MenuItem::Separator,
                StandardItem { label: "Quit Accordo".into(), activate: Box::new(|_: &mut Self| send(Event::Quit)), ..Default::default() }.into(),
            ]
        }

        fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
            // The panel restarted, or the extension was turned off: the icon comes back with it.
            tracing::info!("tray: the system tray went away ({reason:?})");
            true
        }
    }

    /// The tray lives on a thread of its own: ksni's blocking calls wait on D-Bus, and that's no
    /// place for the UI thread. The app talks to it with these.
    enum Cmd {
        Start(iced::futures::channel::oneshot::Sender<bool>),
        Unread(u64),
        Stop,
    }

    static TRAY: LazyLock<Option<std::sync::mpsc::Sender<Cmd>>> = LazyLock::new(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("tray".into()).spawn(move || run(rx)).ok().map(|_| tx)
    });

    fn run(commands: std::sync::mpsc::Receiver<Cmd>) {
        let mut handle: Option<Handle<AccordoTray>> = None;
        let mut unread = 0;
        for cmd in commands {
            match cmd {
                Cmd::Start(reply) => {
                    if handle.is_none() {
                        match (AccordoTray { unread }).spawn() {
                            Ok(h) => {
                                tracing::info!("tray: icon up");
                                handle = Some(h);
                            }
                            Err(e) => tracing::info!("tray: no system tray here ({e})"),
                        }
                    }
                    let _ = reply.send(handle.is_some());
                }
                Cmd::Unread(n) => {
                    unread = n;
                    if let Some(h) = &handle {
                        h.update(|t| t.unread = n);
                    }
                }
                Cmd::Stop => {
                    if let Some(h) = handle.take() {
                        h.shutdown().wait();
                        tracing::info!("tray: icon taken down");
                    }
                }
            }
        }
    }

    fn command(cmd: Cmd) -> bool {
        TRAY.as_ref().is_some_and(|tx| tx.send(cmd).is_ok())
    }

    pub async fn start() -> bool {
        let (reply, answer) = iced::futures::channel::oneshot::channel();
        command(Cmd::Start(reply)) && answer.await.unwrap_or(false)
    }

    pub fn stop() {
        command(Cmd::Stop);
    }

    pub fn set_unread(n: u64) {
        static LAST: Mutex<u64> = Mutex::new(0);
        let Ok(mut last) = LAST.lock() else { return };
        if *last != n {
            *last = n;
            command(Cmd::Unread(n));
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub async fn start() -> bool {
        false
    }
    pub fn stop() {}
    pub fn set_unread(_: u64) {}
}

/// Puts the icon up; false: this desktop has no tray (or it couldn't be reached).
pub async fn start() -> bool {
    imp::start().await
}

/// Takes the icon down (turned off in App settings).
pub fn stop() {
    imp::stop()
}

/// How many messages wait unread (the dot, the tooltip). Cheap when it didn't change.
pub fn set_unread(n: u64) {
    imp::set_unread(n)
}
