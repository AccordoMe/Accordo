// SPDX-License-Identifier: GPL-3.0-or-later
//! Picking a file or a folder, drawn by the app in its own style (instead of the system dialog):
//! places on the left, the folder's contents on the right; folders first.
//!
//! Reading a directory is **blocking IO** and never happens in `update`: the state only records where
//! we are and that a read is in flight, and the caller (`app/mod.rs`) runs [`entries`] on a worker.
//! A folder on a slow USB drive or a dying disk therefore shows "Reading…" instead of freezing the
//! window — which is exactly the case this picker is used for.

use std::path::{Path, PathBuf};

use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, row, scrollable, space, svg, text, text_input, Column};
use iced::{Alignment, Color, Fill, Font};

use super::overlay;
use super::ui::{icon, El};
use crate::app::Message;
use crate::icons;
use crate::theme::{self, *};

/// What the picked file is for (the app acts on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    ChatKeyFile,
    /// The JSON the offline export script writes, for "Load from external wallets".
    WalletImport,
    /// A whole folder — the wallet's database lives inside it. Choose, not browse-into-only.
    WalletFolder,
    /// A file to send in the open chat (any kind, up to 10 MB).
    Attachment,
    /// A drop's wallet list (CSV / JSON / text).
    #[cfg(feature = "drops")]
    DropList,
    /// A picture for the open Manage Room's group.
    RoomAvatar,
    /// A picture for the account.
    ProfileAvatar,
    /// The wide picture across the top of the account's profile.
    ProfileBanner,
    /// An organization's logo (the new one's, or one I own).
    OrgLogo,
}

const PICTURES: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp"];

#[derive(Debug, Clone)]
pub enum PickerMsg {
    Open(Purpose),
    Go(PathBuf),
    Select(PathBuf),
    /// Typing in the path bar.
    Path(String),
    /// Enter in the path bar: go there, or take the file if it is one.
    GoTyped,
    /// Show or hide dotfiles and dot-folders.
    Hidden(bool),
    /// List every file, not only the kinds this picker can use (nothing else becomes selectable).
    All(bool),
    SortBy(Sort),
    /// The worker finished reading `dir`.
    Loaded(PathBuf, Result<Vec<Item>, String>),
    Confirm,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<chrono::DateTime<chrono::Local>>,
    /// A symlink (a folder link opens its target, a file link is taken as the file).
    pub is_link: bool,
    /// The extension is one this picker accepts (folders are always usable).
    pub usable: bool,
}

#[derive(Debug, Clone)]
pub struct State {
    pub purpose: Purpose,
    pub dir: PathBuf,
    /// What the path bar shows: typed by hand or replaced on every navigation.
    pub query: String,
    /// Dotfiles and dot-folders are listed too.
    pub show_hidden: bool,
    /// Every file is listed, not only the accepted kinds.
    pub all_files: bool,
    pub sort: Sort,
    pub sort_desc: bool,
    pub items: Vec<Item>,
    pub selected: Option<PathBuf>,
    pub error: Option<String>,
    /// A directory read is in flight.
    pub loading: bool,
}

impl Purpose {
    fn title(self) -> &'static str {
        match self {
            Purpose::ChatKeyFile => "Load your chat key file",
            Purpose::WalletImport => "Load a wallet export",
            Purpose::WalletFolder => "Choose the wallet's database folder",
            Purpose::Attachment => "Attach a file",
            Purpose::RoomAvatar => "The room's picture",
            Purpose::ProfileAvatar => "Your picture",
            Purpose::ProfileBanner => "Your profile banner",
            Purpose::OrgLogo => "The organization's logo",
            #[cfg(feature = "drops")]
            Purpose::DropList => "Load a wallet list",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Purpose::ChatKeyFile => "The .json file downloaded with \"Download key file\" (accordo_e2ee_keys_…).",
            Purpose::WalletImport => "The JSON the offline export script wrote (accordo_wallets_…). It holds private keys: delete it after the import.",
            Purpose::WalletFolder => "The browser profile (…/google-chrome/Default), its Local Extension Settings folder, or the wallet's own folder. Read on a copy — the browser can stay open.",
            Purpose::Attachment => "Up to 10 MB. In private chats it's encrypted before it leaves this computer.",
            Purpose::RoomAvatar | Purpose::ProfileAvatar | Purpose::OrgLogo => "PNG, JPEG, WebP, GIF or BMP — made 160 px before it's sent. Everyone who sees it can see it: it isn't encrypted.",
            Purpose::ProfileBanner => "PNG, JPEG, WebP, GIF or BMP — cut to 3:1 around the middle and made 1500×500 before it's sent. Anyone who opens your profile sees it.",
            #[cfg(feature = "drops")]
            Purpose::DropList => "CSV lines `address, amount, name, plan` or JSON [{address, amount, name, plan}], up to 20 MB.",
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Purpose::ChatKeyFile | Purpose::WalletImport => &["json"],
            Purpose::WalletFolder | Purpose::Attachment => &[],
            Purpose::RoomAvatar | Purpose::ProfileAvatar | Purpose::OrgLogo | Purpose::ProfileBanner => PICTURES,
            #[cfg(feature = "drops")]
            Purpose::DropList => &["csv", "json", "txt", "tsv"],
        }
    }

    /// This picker takes a folder, not a file: the footer then offers the current folder.
    pub fn folders(self) -> bool {
        matches!(self, Purpose::WalletFolder)
    }
}

/// The person's home folder — where their files are. Inside a snap $HOME is the app's own folder
/// (~/snap/accordo/<revision>), and the real one is $SNAP_REAL_HOME.
pub fn home() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) { var("USERPROFILE") } else { var("SNAP_REAL_HOME").or_else(|| var("HOME")) }.unwrap_or_else(|| PathBuf::from("/"))
}

/// Where downloads usually are: XDG's setting on Linux, ~/Downloads elsewhere.
pub fn downloads() -> PathBuf {
    let home = home();
    if let Ok(dirs) = std::fs::read_to_string(home.join(".config/user-dirs.dirs")) {
        for line in dirs.lines() {
            if let Some(v) = line.strip_prefix("XDG_DOWNLOAD_DIR=") {
                let p = v.trim_matches('"').replace("$HOME", &home.to_string_lossy());
                if Path::new(&p).is_dir() {
                    return PathBuf::from(p);
                }
            }
        }
    }
    home.join("Downloads")
}

/// Mounted drives, so a pulled disk is one click away instead of `/media/<user>/<uuid>` typed by hand.
pub fn mounts() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for root in ["/media", "/mnt", "/run/media"] {
        let Ok(level1) = std::fs::read_dir(root) else { continue };
        for a in level1.flatten() {
            let mut candidates = vec![a.path()];
            if let Ok(level2) = std::fs::read_dir(a.path()) {
                candidates.extend(level2.flatten().map(|b| b.path()));
            }
            for c in candidates {
                if !c.is_dir() {
                    continue;
                }
                // A disk with a filesystem on it: NTFS from Windows, ext4 with lost+found, or similar.
                let looks_like_drive = c.join("Windows").is_dir() || c.join("lost+found").exists() || c.join("System Volume Information").exists();
                if looks_like_drive && !out.iter().any(|(_, p)| *p == c) {
                    let label = c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    out.push((label, c));
                }
            }
        }
    }
    out.sort();
    out
}

/// `~`, `~/x` and `$HOME/x` in a typed path, without a shell.
pub fn expand(text: &str) -> PathBuf {
    let home = home();
    let h = home.display().to_string();
    let t = text.trim().replace("${HOME}", &h).replace("$HOME", &h);
    if t == "~" {
        return home;
    }
    match t.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(t),
    }
}

/// Reads one directory. **Blocking**: call it on a worker thread, never in `update`.
pub fn entries(dir: &Path, purpose: Purpose, show_hidden: bool, all_files: bool) -> Result<Vec<Item>, String> {
    let exts = purpose.extensions();
    let read = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => format!("Can't open {}: permission denied", dir.display()),
        _ => format!("Can't open {}: {e}", dir.display()),
    })?;
    let mut items: Vec<Item> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && !show_hidden {
                return None;
            }
            // `metadata()` follows a symlink: a link to a folder is a folder here, and a dangling
            // link is dropped rather than shown as a file that cannot be read.
            let meta = e.metadata().ok()?;
            let is_dir = meta.is_dir();
            let usable = is_dir
                || exts.is_empty()
                || e.path().extension().and_then(|x| x.to_str()).is_some_and(|x| exts.iter().any(|w| w.eq_ignore_ascii_case(x)));
            if !is_dir && !usable && !all_files {
                return None;
            }
            Some(Item {
                path: e.path(),
                name,
                is_dir,
                size: meta.len(),
                modified: meta.modified().ok().map(chrono::DateTime::<chrono::Local>::from),
                is_link: std::fs::symlink_metadata(e.path()).map(|m| m.file_type().is_symlink()).unwrap_or(false),
                usable,
            })
        })
        .collect();
    sort_items(&mut items, Sort::Name, false);
    Ok(items)
}

/// What to look at first on a disk pulled out of a machine: a wallet's storage, a wallet file, a
/// password database. Two cheap stats per folder, no walking of the tree.
pub fn badge(item: &Item) -> Option<&'static str> {
    if item.is_dir {
        if item.path.join("CURRENT").is_file() && item.path.join("LOCK").exists() {
            return Some("LevelDB");
        }
        if item.path.join("wallet.dat").is_file() {
            return Some("wallet.dat");
        }
        return None;
    }
    let name = item.name.to_lowercase();
    if name == "wallet.dat" {
        return Some("wallet");
    }
    if name.ends_with(".kdbx") {
        return Some("KeePass");
    }
    if name.ends_with(".pst") || name.ends_with(".ost") {
        return Some("Outlook");
    }
    None
}

pub fn sort_items(items: &mut [Item], by: Sort, desc: bool) {
    items.sort_by(|a, b| {
        // Folders stay on top whatever the order: reversing the whole comparison would put them at
        // the bottom, which is not what "sort by size, descending" means in any file manager.
        let folders = b.is_dir.cmp(&a.is_dir);
        if folders != std::cmp::Ordering::Equal {
            return folders;
        }
        let field = match by {
            Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            Sort::Size => a.size.cmp(&b.size),
            Sort::Modified => a.modified.cmp(&b.modified),
        };
        if desc {
            field.reverse()
        } else {
            field
        }
    });
}

/// The path field (focused when the picker is opened, so a pasted path lands at once).
pub const PATH_ID: &str = "picker-path";

impl State {
    /// Opens in Downloads (where a key file usually is), else the home folder. The listing itself is
    /// fetched by the caller — nothing is read here.
    pub fn new(purpose: Purpose) -> Self {
        let start = Some(downloads()).filter(|d| d.is_dir()).unwrap_or_else(home);
        Self {
            purpose,
            dir: start.clone(),
            query: start.display().to_string(),
            show_hidden: false,
            all_files: false,
            sort: Sort::Name,
            sort_desc: false,
            items: Vec::new(),
            selected: None,
            error: None,
            loading: true,
        }
    }

    /// Records the new folder and clears the selection; the caller then loads it.
    pub fn go(&mut self, dir: PathBuf) {
        if dir == self.dir && !self.items.is_empty() {
            return;
        }
        self.query = dir.display().to_string();
        self.dir = dir;
        self.selected = None;
        self.error = None;
        self.items.clear();
        self.loading = true;
    }

    /// Enter in the path bar: `~` and `$HOME` expand; a folder is opened, a file of the right kind is
    /// selected (and its folder shown), anything else is a visible error. Returns the folder to load.
    pub fn go_typed(&mut self) -> Option<PathBuf> {
        let path = expand(self.query.trim());
        if path.as_os_str().is_empty() {
            return None;
        }
        match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => {
                if path == self.dir {
                    return None;
                }
                self.go(path.clone());
                Some(path)
            }
            Ok(_) => {
                let allowed = self.purpose.extensions();
                let ok = allowed.is_empty()
                    || path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        let e = e.to_ascii_lowercase();
                        allowed.iter().any(|w| *w == e)
                    });
                if !ok {
                    self.error = Some(format!("This needs one of: {}", allowed.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ")));
                    return None;
                }
                self.selected = Some(path.clone());
                let parent = path.parent().map(Path::to_path_buf);
                match parent {
                    Some(parent) => {
                        self.go(parent);
                        self.selected = Some(path);
                        self.loading = false;
                        None
                    }
                    None => None,
                }
            }
            Err(_) => {
                self.error = Some(format!("No such folder or file: {}", path.display()));
                None
            }
        }
    }

    pub fn update(&mut self, msg: PickerMsg) {
        match msg {
            PickerMsg::Go(dir) => self.go(dir),
            PickerMsg::Select(path) => self.selected = Some(path),
            PickerMsg::Path(v) => self.query = v,
            PickerMsg::All(on) => {
                self.all_files = on;
                self.items.clear();
                self.loading = true;
            }
            PickerMsg::SortBy(by) => {
                if self.sort == by {
                    self.sort_desc = !self.sort_desc;
                } else {
                    self.sort = by;
                    self.sort_desc = false;
                }
                let (sort, desc) = (self.sort, self.sort_desc);
                sort_items(&mut self.items, sort, desc);
            }
            PickerMsg::Loaded(dir, result) => {
                if dir != self.dir {
                    return; // a stale answer for a folder we already left
                }
                self.loading = false;
                match result {
                    Ok(items) => {
                        self.items = items;
                        let (sort, desc) = (self.sort, self.sort_desc);
                        sort_items(&mut self.items, sort, desc);
                        self.error = None;
                    }
                    Err(e) => {
                        self.items.clear();
                        self.error = Some(e);
                    }
                }
            }
            PickerMsg::Hidden(on) => {
                self.show_hidden = on;
                self.items.clear();
                self.loading = true;
            }
            PickerMsg::Open(_) | PickerMsg::Confirm | PickerMsg::Close | PickerMsg::GoTyped => {}
        }
    }
}

fn file_icon(purpose: Purpose, item: &Item) -> svg::Handle {
    if item.is_dir {
        return icons::briefcase();
    }
    if purpose == Purpose::ChatKeyFile {
        return icons::key_round();
    }
    let lower = item.name.to_lowercase();
    if [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|e| lower.ends_with(e)) { icons::image() } else { icons::paperclip() }
}

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} kB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1048576.0)
    }
}

pub fn view(state: &State) -> El<'_> {
    let msg = Message::Picker;
    let header = row![
        icon(icons::upload(), 17, INDIGO_SOFT),
        text(state.purpose.title()).size(16).font(BOLD).color(Color::WHITE),
        space().width(Fill),
        button(icon(icons::x(), 16, MUTED)).padding(2).style(ghost(6.0, rgba(0xffffff, 0.06))).on_press(msg(PickerMsg::Close)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let place = |label: String, handle: svg::Handle, path: PathBuf| -> El<'_> {
        let here = state.dir == path;
        button(row![icon(handle, 14, if here { Color::WHITE } else { MUTED }), text(label).size(12.5)].spacing(8).align_y(Alignment::Center))
            .width(Fill)
            .padding([7, 10])
            .style(selectable(here, rgba(0x6366f1, 0.2), 6.0))
            .on_press_maybe(path.is_dir().then(|| msg(PickerMsg::Go(path))))
            .into()
    };
    let h = home();
    let mut places = column![
        place("Home".into(), icons::user(), h.clone()),
        place("Downloads".into(), icons::download(), downloads()),
        place("Desktop".into(), icons::app_window(), h.join("Desktop")),
        place("Documents".into(), icons::receipt(), h.join("Documents")),
    ]
    .spacing(2)
    .width(190);
    let drives = mounts();
    if !drives.is_empty() {
        places = places.push(container(space().height(6)));
        for (label, path) in drives {
            places = places.push(place(label, icons::hard_drive(), path));
        }
    }

    let up = state.dir.parent().map(Path::to_path_buf);
    // Two rows: the path gets the whole width (a long profile path was pushing the toggles out of
    // the modal), and the switches sit under it where they can never be clipped.
    let path_bar = row![
        button(icon(icons::arrow_up_right(), 14, MUTED)).padding([6, 8]).style(tone_button(Tone::Dark)).on_press_maybe(up.map(|p| msg(PickerMsg::Go(p)))),
        text_input("/path/to/folder or file — ~ is your home folder", &state.query)
            .id(PATH_ID)
            .size(12)
            .font(Font::MONOSPACE)
            .padding([7, 10])
            .width(Fill)
            .style(field)
            .on_input(move |v| msg(PickerMsg::Path(v)))
            .on_submit(msg(PickerMsg::GoTyped)),
        button(icon(icons::chevron_right(), 14, MUTED)).padding([6, 8]).style(tone_button(Tone::Dark)).on_press(msg(PickerMsg::GoTyped)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let switches = row![
        button(row![icon(if state.show_hidden { icons::eye() } else { icons::eye_off() }, 12, if state.show_hidden { Color::WHITE } else { MUTED }), text("hidden").size(10.5).color(if state.show_hidden { Color::WHITE } else { MUTED })].spacing(4).align_y(Alignment::Center))
            .padding([4, 8])
            .style(tone_button(if state.show_hidden { Tone::Accent } else { Tone::Dark }))
            .on_press(msg(PickerMsg::Hidden(!state.show_hidden))),
        button(text("all files").size(10.5).font(SEMIBOLD).color(if state.all_files { Color::WHITE } else { MUTED }))
            .padding([4, 8])
            .style(tone_button(if state.all_files { Tone::Accent } else { Tone::Dark }))
            .on_press(msg(PickerMsg::All(!state.all_files))),
        space().width(Fill),
        text(format!("{} item(s)", state.items.len())).size(10.5).color(FAINT),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let head = |caption: &'static str, by: Sort| -> El<'_> {
        let on = state.sort == by;
        let arrow = if on && state.sort_desc { " ↓" } else if on { " ↑" } else { "" };
        button(text(format!("{caption}{arrow}")).size(11).color(if on { Color::WHITE } else { MUTED }))
            .padding(0)
            .style(ghost(4.0, Color::TRANSPARENT))
            .on_press(msg(PickerMsg::SortBy(by)))
            .into()
    };
    let columns = row![space().width(24), head("Name", Sort::Name), space().width(Fill), head("Size", Sort::Size), space().width(20), head("Modified", Sort::Modified)]
        .spacing(10)
        .align_y(Alignment::Center);

    let mut list = Column::new().spacing(1);
    if state.loading {
        list = list.push(container(row![icon(icons::refresh_cw(), 13, MUTED), text("Reading…").size(12).color(FAINT)].spacing(6)).padding(14));
    } else if state.items.is_empty() {
        let what = if state.purpose.extensions().is_empty() {
            "Nothing here".to_string()
        } else {
            format!("No folders or .{} files here — the «all» button shows the rest", state.purpose.extensions().join(", ."))
        };
        list = list.push(container(text(what).size(12).color(FAINT)).padding(14));
    }
    // A folder on an old disk can hold tens of thousands of entries: draw the first screenful, and
    // let the sort buttons reorder the whole list rather than build every widget.
    const DRAWN: usize = 300;
    for item in state.items.iter().take(DRAWN) {
        let selected = state.selected.as_ref() == Some(&item.path);
        let mut line = row![
            icon(file_icon(state.purpose, item), 14, if item.is_dir { INDIGO_ICON } else { AMBER_TEXT }),
            container(text(item.name.clone()).size(12.5).color(if selected { Color::WHITE } else { TEXT_BODY }).wrapping(Wrapping::None)).width(Fill).clip(true),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        if let Some(badge) = badge(item) {
            line = line.push(container(text(badge).size(9.5).font(SEMIBOLD).color(hex(0x34d399))).padding([1, 5]).style(boxed(rgba(0x34d399, 0.1), rgba(0x34d399, 0.35), 4.0)));
        }
        if !item.usable && !item.is_dir {
            line = line.push(text("not usable").size(9.5).color(FAINT));
        }
        if item.is_link {
            line = line.push(text("→").size(11).color(FAINT));
        }
        line = line
            .push(text(if item.is_dir { String::new() } else { size(item.size) }).size(11).font(Font::MONOSPACE).color(FAINT).width(70))
            .push(text(item.modified.map(|m| m.format("%b %-d, %H:%M").to_string()).unwrap_or_default()).size(11).color(FAINT).width(96));
        if item.is_dir {
            line = line.push(
                button(icon(icons::chevron_right(), 13, TEXT_SECONDARY))
                    .padding([3, 5])
                    .style(ghost(4.0, rgba(0xffffff, 0.08)))
                    .on_press(msg(PickerMsg::Go(item.path.clone()))),
            );
        }
        list = list.push(button(line).width(Fill).padding([6, 10]).style(selectable(selected, rgba(0x6366f1, 0.22), 6.0)).on_press(msg(PickerMsg::Select(item.path.clone()))));
    }
    if state.items.len() > DRAWN {
        list = list.push(container(text(format!("… {} more in this folder", state.items.len() - DRAWN)).size(11).color(FAINT)).padding([8, 14]));
    }

    let mut right = column![path_bar, switches, columns, container(scrollable(list).height(Fill).style(thin_scroll)).height(320).style(boxed(rgba(0xffffff, 0.015), BORDER, 8.0))].spacing(8).width(Fill);
    if let Some(e) = &state.error {
        right = right.push(text(e.clone()).size(12).color(DANGER_TEXT));
    }

    let folders = state.purpose.folders();
    let chosen = if folders {
        Some(state.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| state.dir.display().to_string()))
    } else {
        state.selected.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
    };
    let footer = row![
        text(match (&chosen, folders) {
            (Some(name), true) => format!("This folder: {name}"),
            (Some(name), false) => format!("Selected: {name}"),
            (None, _) => state.purpose.hint().to_string(),
        })
        .size(12)
        .color(if chosen.is_some() { TEXT_BODY } else { FAINT })
        .width(Fill),
        button(text("Cancel").size(13)).padding([8, 16]).style(secondary).on_press(msg(PickerMsg::Close)),
        button(text(if folders { "Use this folder" } else { "Open" }).size(13).font(SEMIBOLD)).padding([8, 18]).style(tone_button(Tone::Accent)).on_press_maybe((chosen.is_some() && !state.loading).then(|| msg(PickerMsg::Confirm))),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let body = column![header, row![places, container(space().width(1).height(Fill)).height(380).style(theme::rule), right].spacing(12), footer].spacing(14);
    overlay::modal(container(body).width(880).padding(20).style(modal), msg(PickerMsg::Close))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths_expand_home() {
        let home = home();
        assert_eq!(expand("~"), home);
        assert_eq!(expand("~/Documents"), home.join("Documents"));
        assert_eq!(expand("${HOME}/x"), home.join("x"));
        assert_eq!(expand("$HOME/y"), home.join("y"));
        assert_eq!(expand("  /tmp  "), PathBuf::from("/tmp"));
    }

    #[test]
    fn a_typed_folder_opens_and_a_typed_file_is_taken() {
        let dir = std::env::temp_dir().join("accordo_picker_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("keys.json"), "{}").unwrap();
        std::fs::write(dir.join(".hidden.json"), "{}").unwrap();
        std::fs::write(dir.join("note.txt"), "x").unwrap();

        let visible = entries(&dir, Purpose::WalletImport, false, false).unwrap();
        assert!(visible.iter().any(|i| i.name == "keys.json"));
        assert!(!visible.iter().any(|i| i.name == ".hidden.json"), "dotfiles need the toggle");
        assert!(!visible.iter().any(|i| i.name == "note.txt"), "wrong extension is filtered out");

        let every = entries(&dir, Purpose::WalletImport, true, true).unwrap();
        assert!(every.iter().any(|i| i.name == ".hidden.json"));
        assert!(every.iter().any(|i| i.name == "note.txt"));
        assert!(every.iter().find(|i| i.name == "note.txt").is_some_and(|i| !i.usable));

        let mut st = State::new(Purpose::WalletImport);
        st.query = dir.join("keys.json").display().to_string();
        st.go_typed();
        assert_eq!(st.selected, Some(dir.join("keys.json")));

        st.query = dir.join("nope.json").display().to_string();
        st.go_typed();
        assert!(st.error.is_some(), "a missing path is reported, not ignored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_come_first_and_sorting_holds() {
        let mk = |name: &str, is_dir: bool, size: u64| Item { path: PathBuf::from(name), name: name.into(), is_dir, size, modified: None, is_link: false, usable: true };
        let mut items = vec![mk("b.json", false, 300), mk("a", true, 0), mk("a.json", false, 100)];
        sort_items(&mut items, Sort::Name, false);
        assert!(items[0].is_dir, "folders first");
        assert_eq!(items[1].name, "a.json");
        assert_eq!(items[2].name, "b.json");
        sort_items(&mut items, Sort::Size, false);
        assert_eq!(items[1].size, 100);
        sort_items(&mut items, Sort::Size, true);
        assert!(items[0].is_dir, "folders stay first when descending");
        assert_eq!(items[1].size, 300, "…and the files go down");
    }

    #[test]
    fn a_wallet_looking_folder_gets_a_badge() {
        let dir = std::env::temp_dir().join("accordo_badge_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CURRENT"), "MANIFEST-1").unwrap();
        std::fs::write(dir.join("LOCK"), "").unwrap();
        let item = Item { path: dir.clone(), name: "db".into(), is_dir: true, size: 0, modified: None, is_link: false, usable: true };
        assert_eq!(badge(&item), Some("LevelDB"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
