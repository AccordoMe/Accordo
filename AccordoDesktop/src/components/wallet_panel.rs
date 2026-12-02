// SPDX-License-Identifier: GPL-3.0-or-later
//! "Wallet Portfolio" drawer (WalletModal.tsx, WalletKeyReveal.tsx, AddressIdenticon.tsx):
//! unlock with the master password, the wallet list (search, active one, right-click / ⋯ menu:
//! make active, copy, rename, show key, remove), and adding a wallet — a new EVM key or an
//! imported one, sealed with the unlocked session and saved with the account.

use iced::widget::{button, center, checkbox, column, container, mouse_area, row, scrollable, space, svg, text, text_editor, text_input, Column};
use iced::{Alignment, Color, Fill, Font, Length};
use zeroize::Zeroizing;

use super::overlay;
use super::ui::{icon, El};
use crate::app::{Message, Nav};
use crate::icons;
use crate::store::app_store::SecureWallet;
use crate::theme::{self, *};
use crate::wallets;

/// How long a revealed key stays on screen.
pub const HIDE_AFTER_S: u32 = 30;

/// A secret travelling in a message: never printed.
#[derive(Clone)]
pub struct Secret(pub Zeroizing<String>);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddMode {
    #[default]
    Generate,
    Import,
}

/// The variants carry whole vault descriptors, so the enum is as big as its largest one — fine for
/// a UI message that is built and dropped per click.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum WalletMsg {
    Search(String),
    StartAdd,
    Back,
    Mode(AddMode),
    /// Open the "load from external wallets" modal.
    ImportOpen,
    /// Pick the JSON the export script wrote.
    ImportFile,
    /// Pick the folder that holds the wallet's LevelDB.
    ImportFolder,
    /// That folder was read (or refused).
    ImportVault(Result<crate::wallets::vault_file::Detected, String>),
    ImportIterations(String),
    /// The KDF's HMAC hash and the block cipher (detailed settings).
    ImportHash(crate::wallets::vault_file::Hash),
    ImportCipher(crate::wallets::vault_file::Cipher),
    ImportPassword(String),
    /// Try the password against the vault on screen.
    ImportCheck,
    /// The answer to Check.
    ImportChecked(Result<Vec<crate::wallets::vault_file::Account>, String>),
    /// Typing in the paste box.
    ImportKeys(iced::widget::text_editor::Action),
    ImportToggle(usize),
    ImportAll(bool),
    ImportCancel,
    ImportCommit,
    Regenerate,
    /// Generate an EVM key, or a Solana one.
    Chain(bool),
    Name(String),
    Key(String),
    Address(String),
    ToggleKey,
    CopyNewAddress,
    CopyNewKey,
    Save,
    Menu(Option<String>),
    MakeActive(String),
    CopyAddress(String),
    Rename(String),
    RenameValue(String),
    RenameCommit,
    Reveal(String),
    RevealPassword(String),
    RevealSubmit,
    RevealDone(Result<Secret, String>),
    RevealShow,
    RevealCopy,
    RevealClose,
    RevealTick,
    /// Show in / hide from the profile (others see only the shown ones).
    TogglePublic(String),
    Delete(String),
    DeleteConfirm,
    DeleteCancel,
}

/// One account found by the import modal, waiting for a tick.
pub struct Candidate {
    pub address: String,
    pub name: String,
    pub key: Zeroizing<String>,
    pub picked: bool,
    /// Already in the wallet list: shown, but importing it twice would duplicate the entry.
    pub duplicate: bool,
}

impl std::fmt::Debug for Candidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Candidate").field("address", &self.address).field("name", &self.name).field("picked", &self.picked).field("duplicate", &self.duplicate).finish_non_exhaustive()
    }
}

/// "Load from external wallets": the JSON the offline export script writes (a seed phrase and the
/// keys MetaMask exported separately), or private keys pasted by hand. Nothing here contacts a
/// wallet or a browser profile — the file is the only door, and the keys are sealed on save.
pub struct Import {
    /// "MetaMask" and the like: the default wallet names come from it.
    pub source: String,
    /// The BIP-39 phrase from the file, if it had one.
    pub seed: Zeroizing<String>,
    /// How many accounts to derive from `seed` (the number the exporting wallet had).
    pub derive: usize,
    /// Pasted private keys, one per line.
    pub keys: text_editor::Content,
    pub found: Vec<Candidate>,
    pub error: Option<String>,
    /// Addresses already in the list (lowercase), so a double import can't happen.
    pub existing: Vec<String>,
    /// The vault read out of a picked folder, and the KDF settings shown under it.
    pub vault: Option<crate::wallets::vault_file::Detected>,
    pub iterations: String,
    pub hash: crate::wallets::vault_file::Hash,
    pub cipher: crate::wallets::vault_file::Cipher,
    /// The wallet's own password: kept only until Check opens the vault.
    pub password: Zeroizing<String>,
    pub busy: bool,
}

impl Default for Import {
    fn default() -> Self {
        Self { source: String::new(), seed: Zeroizing::default(), derive: 0, keys: text_editor::Content::new(), found: Vec::new(), error: None, existing: Vec::new(), vault: None, iterations: String::new(), hash: Default::default(), cipher: Default::default(), password: Zeroizing::default(), busy: false }
    }
}

impl Import {
    pub fn new(existing: Vec<String>) -> Self {
        Self { existing, ..Self::default() }
    }

    /// Rebuilds the preview from the phrase and the pasted keys.
    pub fn scan(&mut self) {
        self.found.clear();
        self.error = None;
        let source = Some(self.source.trim()).filter(|s| !s.is_empty()).unwrap_or("Imported").to_string();
        if self.derive > 0 && !self.seed.is_empty() {
            match wallets::evm::from_phrase(&self.seed, self.derive.min(50)) {
                Ok(list) => {
                    for (address, key) in list {
                        self.push(source.clone(), address, key, None);
                    }
                }
                Err(e) => self.error = Some(e),
            }
        }
        let mut bad = 0usize;
        for line in self.keys.text().lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>() {
            match wallets::address_of(line) {
                Some(address) => {
                    let key = if address.starts_with("0x") { wallets::evm::normalize_key(line) } else { wallets::sol::normalize_key(line) };
                    self.push(source.clone(), address, Zeroizing::new(key), None);
                }
                None => bad += 1,
            }
        }
        if bad > 0 {
            self.error = Some(format!("{bad} pasted line(s) aren't keys Accordo can read (EVM 64 hex, Solana base58)"));
        }
    }

    fn push(&mut self, source: String, address: String, key: Zeroizing<String>, named: Option<String>) {
        let lower = address.to_lowercase();
        if self.found.iter().any(|c| c.address.to_lowercase() == lower) {
            return;
        }
        let duplicate = self.existing.contains(&lower);
        let name = named.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("{source} {}", self.found.len() + 1));
        self.found.push(Candidate { address, name, key, picked: !duplicate, duplicate });
    }

    /// The accounts a vault opened to, as candidates.
    pub fn adopt(&mut self, accounts: Vec<crate::wallets::vault_file::Account>) {
        self.found.clear();
        let source = Some(self.source.trim()).filter(|s| !s.is_empty()).unwrap_or("Imported").to_string();
        for a in accounts {
            self.push(source.clone(), a.address, a.key, a.name);
        }
    }

    /// How many of the found accounts will actually be imported.
    pub fn picked(&self) -> usize {
        self.found.iter().filter(|c| c.picked && !c.duplicate).count()
    }

    /// Reads the export script's file:
    /// `{"accordo_wallet_import":1,"source":"MetaMask","seed":"…","derive":4,"private_keys":["0x…"]}`
    pub fn load_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("Can't read the file: {e}"))?;
        if meta.len() > 256 * 1024 {
            return Err("That file is too big to be a wallet export.".to_string());
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("Can't read the file: {e}"))?;
        let json: serde_json::Value = serde_json::from_str(&text).map_err(|_| "That file isn't an export from the script.".to_string())?;
        if json.get("accordo_wallet_import").and_then(serde_json::Value::as_u64) != Some(1) {
            return Err("That file isn't an export from the script (no \"accordo_wallet_import\": 1).".to_string());
        }
        self.source = json.get("source").and_then(serde_json::Value::as_str).unwrap_or("Imported").to_string();
        let seed = json.get("seed").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        if !seed.is_empty() {
            self.seed = Zeroizing::new(seed);
            self.derive = json.get("derive").and_then(serde_json::Value::as_u64).unwrap_or(1) as usize;
        }
        let keys: Vec<String> = json
            .get("private_keys")
            .and_then(serde_json::Value::as_array)
            .map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let mut pasted = String::new();
        for key in keys {
            pasted.push_str(&key);
            pasted.push('\n');
        }
        if !pasted.is_empty() {
            self.keys = text_editor::Content::with_text(&pasted);
        }
        self.scan();
        Ok(())
    }
}

pub struct Reveal {
    pub wallet_id: String,
    pub password: Zeroizing<String>,
    pub key: Option<Zeroizing<String>>,
    pub shown: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub left: u32,
}

/// The drawer's own state (the unlock form is the settings card's: same password, same timer).
#[derive(Default)]
pub struct State {
    pub search: String,
    pub adding: bool,
    pub mode: AddMode,
    pub name: String,
    pub address: String,
    pub key: Zeroizing<String>,
    pub key_visible: bool,
    pub saving: bool,
    /// The Generate tab makes a Solana key instead of an EVM one.
    pub solana: bool,
    pub menu: Option<String>,
    pub renaming: Option<String>,
    pub rename_value: String,
    pub reveal: Option<Reveal>,
    pub delete: Option<String>,
    /// The "load from external wallets" modal, when open.
    pub import: Option<Import>,
}

impl State {
    /// A new EVM key in the form (handleGenerate).
    pub fn generate(&mut self, count: usize) {
        let (address, key) = if self.solana { wallets::sol::generate() } else { wallets::evm::generate() };
        self.address = address;
        self.key = key;
        self.key_visible = false;
        self.name = format!("Wallet {} ({})", count + 1, if self.solana { "Solana" } else { "EVM" });
    }

    pub fn clear_form(&mut self) {
        self.adding = false;
        self.name.clear();
        self.address.clear();
        self.key = Zeroizing::default();
        self.key_visible = false;
    }
}

/// What the drawer needs from the app.
pub struct Ctx<'a> {
    pub wallets: &'a [SecureWallet],
    pub active: Option<&'a str>,
    pub has_password: bool,
    pub unlocked: bool,
    pub lock_status: Option<El<'a>>,
    pub unlock_form: El<'a>,
    pub api_key_session: bool,
    /// The addresses others see; None: the server has no such choice (no switch then).
    pub public: Option<&'a [String]>,
    /// Solana balance of the active wallet: read-only, so it may be missing or old.
    pub sol: Option<&'a crate::app::sol::Holding>,
}

fn msg(m: WalletMsg) -> Message {
    Message::Wallet(m)
}

// ── identicon ──

fn hsl(h: f32, s: f32, l: f32) -> String {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    format!("#{:02x}{:02x}{:02x}", to(r), to(g), to(b))
}

/// A symmetric 5×5 pattern from the address (AddressIdenticon): same address, same picture.
pub fn identicon_svg(address: &str) -> String {
    // An EVM address is 40 hex characters and is used as-is. Anything else — a Solana base58
    // address, a TON name — is hashed first: filtering non-hex characters out of it would leave
    // almost nothing and give every such wallet the same picture.
    let trimmed = address.trim().to_lowercase();
    let body = trimmed.strip_prefix("0x").unwrap_or(&trimmed);
    let mut hex: String = if body.len() == 40 && body.bytes().all(|b| b.is_ascii_hexdigit()) {
        body.to_string()
    } else {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(address.trim().as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..40].to_string()
    };
    while hex.len() < 40 {
        hex.push('0');
    }
    let byte = |i: usize| u8::from_str_radix(&hex[(i * 2) % 40..(i * 2) % 40 + 2], 16).unwrap_or(0) as u32;
    let hue = ((byte(0) as f32 / 255.0) * 360.0).round();
    let hue2 = (hue as u32 + 120 + byte(1) % 90) % 360;
    let (fg, spot, bg) = (hsl(hue % 360.0, 0.7, 0.62), hsl(hue2 as f32, 0.75, 0.6), hsl(hue % 360.0, 0.35, 0.16));
    let mut rects = String::new();
    for y in 0..5 {
        for x in 0..3 {
            let v = byte(2 + y * 3 + x);
            if v % 3 == 0 {
                continue;
            }
            let c = if v % 7 == 0 { &spot } else { &fg };
            rects.push_str(&format!(r#"<rect x="{x}" y="{y}" width="1" height="1" fill="{c}"/>"#));
            if x < 2 {
                rects.push_str(&format!(r#"<rect x="{}" y="{y}" width="1" height="1" fill="{c}"/>"#, 4 - x));
            }
        }
    }
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 5 5" shape-rendering="crispEdges"><rect width="5" height="5" fill="{bg}"/>{rects}</svg>"#)
}

pub fn identicon<'a>(address: &str, size: f32, radius: f32) -> El<'a> {
    let handle = svg::Handle::from_memory(identicon_svg(address).into_bytes());
    container(svg(handle).width(size).height(size))
        .width(size)
        .height(size)
        .clip(true)
        .style(move |_| container::Style { border: border(Color::TRANSPARENT, 0.0, radius), ..Default::default() })
        .into()
}

// ── pieces ──

fn label<'a>(t: &'a str) -> El<'a> {
    text(t).size(11).color(TEXT_SECONDARY).into()
}

fn link<'a>(handle: svg::Handle, caption: &'a str, colour: Color, on: WalletMsg) -> El<'a> {
    button(row![icon(handle, 12, colour), text(caption).size(11).color(colour)].spacing(4).align_y(Alignment::Center)).padding(0).style(link_button).on_press(msg(on)).into()
}

fn mono_box<'a>(content: String) -> El<'a> {
    container(text(content).size(12).font(Font::MONOSPACE).color(TEXT_BODY)).width(Fill).padding([10, 10]).style(boxed(rgba(0x000000, 0.25), BORDER, 8.0)).into()
}

fn segment_button<'a>(handle: svg::Handle, caption: &'a str, on: bool, m: WalletMsg) -> El<'a> {
    button(center(row![icon(handle, 14, if on { Color::WHITE } else { MUTED }), text(caption).size(12).font(SEMIBOLD)].spacing(6).align_y(Alignment::Center)).height(18))
        .width(Fill)
        .padding([7, 12])
        .style(move |_, status| button::Style {
            background: Some(if on { INDIGO.into() } else if matches!(status, button::Status::Hovered) { rgba(0xffffff, 0.05).into() } else { Color::TRANSPARENT.into() }),
            text_color: if on { Color::WHITE } else { MUTED },
            border: border(Color::TRANSPARENT, 0.0, 8.0),
            ..Default::default()
        })
        .on_press(msg(m))
        .into()
}

/// A small toggle for the detailed vault settings (hash, cipher).
fn chip<'a>(caption: &'a str, on: bool, m: WalletMsg) -> El<'a> {
    button(center(text(caption).size(10.5).font(SEMIBOLD).align_x(iced::alignment::Horizontal::Center)).height(20))
        .padding([3, 8])
        .style(move |_, status| button::Style {
            background: Some(if on {
                rgba(0x6366f1, 0.25).into()
            } else if matches!(status, button::Status::Hovered) {
                rgba(0xffffff, 0.06).into()
            } else {
                rgba(0xffffff, 0.02).into()
            }),
            text_color: if on { Color::WHITE } else { MUTED },
            border: border(if on { INDIGO } else { BORDER }, 1.0, 6.0),
            ..Default::default()
        })
        .on_press(msg(m))
        .into()
}

fn add_form<'a>(st: &'a State) -> El<'a> {
    let back = button(row![icon(icons::arrow_left(), 15, MUTED), text("Back to Wallets").size(12.5).color(MUTED)].spacing(6).align_y(Alignment::Center)).padding(0).style(link_button).on_press(msg(WalletMsg::Back));
    let tabs = container(
        row![
            segment_button(icons::sparkles(), "Generate New", st.mode == AddMode::Generate, WalletMsg::Mode(AddMode::Generate)),
            segment_button(icons::key(), "Import Key", st.mode == AddMode::Import, WalletMsg::Mode(AddMode::Import)),
        ]
        .spacing(6),
    )
    .padding(4)
    .style(boxed(rgba(0x000000, 0.3), rgba(0xffffff, 0.06), 10.0));

    let name_input = text_input(if st.mode == AddMode::Import { "Wallet Name (e.g. Operational)" } else { "Wallet Name" }, &st.name)
        .size(13)
        .padding(10)
        .style(field)
        .on_input(|v| msg(WalletMsg::Name(v)));

    let body: El = if st.mode == AddMode::Generate {
        let chain = |caption: &'a str, on: bool, m: WalletMsg| -> El<'a> {
            button(center(text(caption).size(11.5).font(SEMIBOLD).align_x(iced::alignment::Horizontal::Center)).height(28))
                .width(Fill)
                .padding([6, 8])
                .style(move |_, status| button::Style {
                    background: Some(if on { rgba(0x6366f1, 0.15).into() } else if matches!(status, button::Status::Hovered) { rgba(0xffffff, 0.05).into() } else { rgba(0xffffff, 0.02).into() }),
                    text_color: if on { Color::WHITE } else { MUTED },
                    border: border(if on { INDIGO } else { BORDER }, 1.0, 8.0),
                    ..Default::default()
                })
                .on_press(msg(m))
                .into()
        };
        let key_text = if st.key_visible { st.key.to_string() } else { "•".repeat(st.key.chars().count().max(8)) };
        column![
            column![
                row![
                    text("SELECT BLOCKCHAIN").size(10.5).color(TEXT_SECONDARY),
                    space().width(Fill),
                    button(row![icon(icons::refresh_cw(), 11, hex(0xa5b4fc)), text("Regenerate").size(10.5).color(hex(0xa5b4fc))].spacing(4).align_y(Alignment::Center))
                        .padding([3, 8])
                        .style(outline_indigo)
                        .on_press(msg(WalletMsg::Regenerate)),
                ]
                .align_y(Alignment::Center),
                row![chain("EVM (Ethereum, Base, BSC…)", !st.solana, WalletMsg::Chain(false)), chain("Solana", st.solana, WalletMsg::Chain(true))].spacing(6),
            ]
            .spacing(6),
            column![label("Wallet Name"), name_input].spacing(4),
            column![
                row![label("Public Address"), space().width(Fill), link(icons::copy(), "Copy", hex(0x818cf8), WalletMsg::CopyNewAddress)].align_y(Alignment::Center),
                mono_box(if st.address.is_empty() { "Generating...".into() } else { st.address.clone() }),
            ]
            .spacing(4),
            column![
                row![
                    icon(icons::key(), 12, AMBER),
                    text("Private Key").size(11).font(SEMIBOLD).color(AMBER),
                    space().width(Fill),
                    link(if st.key_visible { icons::eye_off() } else { icons::eye() }, if st.key_visible { "Hide" } else { "Show" }, MUTED, WalletMsg::ToggleKey),
                    link(icons::copy(), "Copy", hex(0x818cf8), WalletMsg::CopyNewKey),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                container(text(key_text).size(12).font(Font::MONOSPACE).color(TEXT_BODY).wrapping(text::Wrapping::Glyph))
                    .width(Fill)
                    .padding([10, 10])
                    .style(boxed(rgba(0xf59e0b, 0.04), rgba(0xf59e0b, 0.3), 8.0)),
            ]
            .spacing(4),
            container(
                row![
                    icon(icons::shield_alert(), 16, hex(0xef4444)),
                    text("Backup required: Save this private key in a safe place. If you reset your vault, this is the only way to recover funds.").size(12).color(hex(0xfca5a5)).line_height(1.45),
                ]
                .spacing(8),
            )
            .padding([10, 12])
            .style(boxed(rgba(0xef4444, 0.08), rgba(0xef4444, 0.3), 8.0)),
            row![
                button(center(text("Cancel").size(13)).height(18)).width(Length::FillPortion(1)).padding([9, 0]).style(tone_button(Tone::Dark)).on_press(msg(WalletMsg::Back)),
                button(center(row![icon(icons::sparkles(), 14, Color::WHITE), text(if st.saving { "Saving..." } else { "Save to Vault" }).size(13).font(SEMIBOLD)].spacing(6).align_y(Alignment::Center)).height(18))
                    .width(Length::FillPortion(2))
                    .padding([9, 0])
                    .style(tone_button(Tone::Accent))
                    .on_press_maybe((!st.saving && !st.key.is_empty()).then(|| msg(WalletMsg::Save))),
            ]
            .spacing(10),
        ]
        .spacing(14)
        .into()
    } else {
        let bad_key = !st.key.is_empty() && st.address.is_empty();
        column![
            text("Import an existing EVM (0x…) or Solana (base58) private key.").size(13).color(TEXT_SECONDARY),
            button(row![icon(icons::upload(), 13, hex(0xa5b4fc)), text("Load from external wallets").size(12.5).color(hex(0xa5b4fc))].spacing(6).align_y(Alignment::Center))
                .padding([6, 10])
                .style(link_button)
                .on_press(msg(WalletMsg::ImportOpen)),
            column![label("Wallet Name"), name_input].spacing(4),
            column![
                label("Private Key"),
                text_input("EVM 0x… or Solana base58 key", &st.key).secure(true).size(13).padding(10).style(field).on_input(|v| msg(WalletMsg::Key(v))).on_submit(msg(WalletMsg::Save)),
            ]
            .push(bad_key.then(|| text("Not a key Accordo can read (EVM 64 hex, or Solana base58)").size(11).color(DANGER_TEXT)))
            .spacing(4),
            column![
                label("Public Address (Auto-detected)"),
                text_input("Public Address", &st.address).size(13).padding(10).font(Font::MONOSPACE).style(field).on_input(|v| msg(WalletMsg::Address(v))),
            ]
            .spacing(4),
            row![
                button(center(text("Back").size(13)).height(18)).width(Fill).padding([9, 0]).style(tone_button(Tone::Dark)).on_press(msg(WalletMsg::Back)),
                button(center(text(if st.saving { "Saving..." } else { "Save Wallet" }).size(13).font(SEMIBOLD)).height(18))
                    .width(Fill)
                    .padding([9, 0])
                    .style(tone_button(Tone::Accent))
                    .on_press_maybe((!st.saving).then(|| msg(WalletMsg::Save))),
            ]
            .spacing(10),
        ]
        .spacing(14)
        .into()
    };
    column![back, tabs, body].spacing(14).into()
}

fn menu<'a>(w: &'a SecureWallet, active: bool, api_key_session: bool, public: Option<bool>) -> El<'a> {
    let item = |handle: svg::Handle, caption: &'a str, danger: bool, m: WalletMsg| -> El<'a> {
        let colour = if danger { hex(0xf87171) } else { hex(0xe2e8f0) };
        button(row![icon(handle, 15, colour), text(caption).size(13).color(colour)].spacing(10).align_y(Alignment::Center))
            .width(Fill)
            .padding([8, 12])
            .style(ghost(6.0, rgba(0xffffff, 0.07)))
            .on_press(msg(m))
            .into()
    };
    let mut col: Column<'_, Message> = column![container(text(&w.name).size(11.5).color(TEXT_SECONDARY)).padding([6, 12])].spacing(2);
    if !active {
        col = col.push(item(icons::circle_check(), "Make active", false, WalletMsg::MakeActive(w.id.clone())));
    }
    col = col.push(item(icons::copy(), "Copy address", false, WalletMsg::CopyAddress(w.id.clone())));
    if let (Some(shown), false) = (public, api_key_session) {
        let (handle, caption) = if shown { (icons::eye_off(), "Hide from profile") } else { (icons::eye(), "Show in profile") };
        col = col.push(item(handle, caption, false, WalletMsg::TogglePublic(w.id.clone())));
    }
    if !api_key_session {
        col = col.push(item(icons::pencil(), "Rename", false, WalletMsg::Rename(w.id.clone())));
        if w.vault.parsed().is_some() {
            col = col.push(item(icons::key_round(), "Show private key", false, WalletMsg::Reveal(w.id.clone())));
        }
        col = col.push(item(icons::trash_2(), "Remove wallet", true, WalletMsg::Delete(w.id.clone())));
    }
    container(col.padding(6)).width(Fill).style(theme::popover).into()
}

fn wallet_row<'a>(st: &'a State, w: &'a SecureWallet, active: bool, api_key_session: bool, public: Option<bool>, sol: Option<&'a crate::app::sol::Holding>) -> El<'a> {
    let name: El = if st.renaming.as_deref() == Some(w.id.as_str()) {
        text_input("Wallet name", &st.rename_value)
            .id(RENAME_ID)
            .size(14)
            .padding([4, 8])
            .style(field)
            .on_input(|v| msg(WalletMsg::RenameValue(v)))
            .on_submit(msg(WalletMsg::RenameCommit))
            .width(200)
            .into()
    } else {
        text(&w.name).size(15).font(BOLD).color(Color::WHITE).into()
    };
    let chain = w.chain.as_deref().unwrap_or("EVM");
    let chain_colour = if chain.eq_ignore_ascii_case("solana") { hex(0x14f195) } else { FAINT };
    let mut chain_line = row![text(chain).size(11).color(chain_colour)].spacing(6).align_y(Alignment::Center);
    if public == Some(true) {
        chain_line = chain_line.push(row![icon(icons::eye(), 11, FAINT), text("In your profile").size(11).color(FAINT)].spacing(4).align_y(Alignment::Center));
    }
    // A Solana balance is read-only and only for the active wallet: the address is enough to read
    // it, no key is touched — which is why it can appear before the wallet is unlocked.
    if active && chain.eq_ignore_ascii_case("solana") {
        let shown: El = match sol {
            Some(h) => match (&h.error, h.lamports) {
                (Some(e), _) => text(format!("balance: {e}")).size(11).color(DANGER_TEXT).into(),
                (_, Some(lamports)) => {
                    let mut line = row![text(format!("◎ {} SOL", crate::sol::sol(lamports))).size(11.5).font(SEMIBOLD).color(hex(0x14f195))]
                        .spacing(6)
                        .align_y(Alignment::Center);
                    // One token is named by its mint (there is no symbol list for Solana yet);
                    // many are only counted, or the line would be the whole screen.
                    if let [token] = h.tokens.as_slice() {
                        let mint = &token.mint;
                        let short = if mint.len() > 9 { format!("{}…{}", &mint[..4], &mint[mint.len() - 4..]) } else { mint.clone() };
                        line = line.push(text(format!("· {short} {}", crate::sol::amount(token.amount, token.decimals))).size(11).color(FAINT));
                    } else if h.tokens.len() > 1 {
                        let extra = h.tokens.len();
                        line = line.push(text(format!("· {extra} tokens")).size(11).color(FAINT));
                    }
                    line.into()
                }
                (None, None) => text("reading…").size(11).color(FAINT).into(),
            },
            None => text("reading…").size(11).color(FAINT).into(),
        };
        chain_line = chain_line.push(shown);
    }
    let card = container(
        row![
            identicon(&w.address, 40.0, 10.0),
            column![name, text(wallets::short(&w.address)).size(12).font(Font::MONOSPACE).color(TEXT_SECONDARY), chain_line].spacing(4),
            space().width(Fill),
        ]
        .push(active.then(|| text("ACTIVE").size(12).font(BOLD).color(INDIGO_SOFT)))
        .push(button(icon(icons::ellipsis_vertical(), 15, TEXT_SECONDARY)).padding(7).style(ghost(6.0, rgba(0xffffff, 0.08))).on_press(msg(WalletMsg::Menu(Some(w.id.clone())))))
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .padding(14)
    .style(move |_| container::Style {
        background: Some(if active { rgba(0x6366f1, 0.08).into() } else { rgba(0xffffff, 0.03).into() }),
        border: border(if active { rgba(0x6366f1, 0.4) } else { BORDER }, 1.0, 12.0),
        ..Default::default()
    });
    let card = mouse_area(card).on_press(msg(WalletMsg::MakeActive(w.id.clone()))).on_right_press(msg(WalletMsg::Menu(Some(w.id.clone())))).interaction(iced::mouse::Interaction::Pointer);
    let mut col = column![card].spacing(6);
    if st.menu.as_deref() == Some(w.id.as_str()) {
        col = col.push(menu(w, active, api_key_session, public));
    }
    col.into()
}

pub const RENAME_ID: &str = "wallet-rename";

pub fn view<'a>(st: &'a State, ctx: Ctx<'a>) -> El<'a> {
    let header = container(
        row![
            column![
                row![icon(icons::wallet(), 18, INDIGO_SOFT), text("Wallet Portfolio").size(20).font(EXTRABOLD).color(Color::WHITE)].spacing(8).align_y(Alignment::Center),
                text("Manage your active payment wallets").size(13).color(TEXT_SECONDARY),
            ]
            .spacing(3),
            space().width(Fill),
            button(center(icon(icons::x(), 15, TEXT_BODY)))
                .width(30)
                .height(30)
                .padding(0)
                .style(|_, status| button::Style {
                    background: Some(rgba(0xffffff, if matches!(status, button::Status::Hovered) { 0.12 } else { 0.06 }).into()),
                    border: iced::Border { radius: 15.0.into(), ..Default::default() },
                    ..Default::default()
                })
                .on_press(Message::CloseWallet),
        ]
        .align_y(Alignment::Center),
    )
    .padding([18, 24]);

    let body: El = if !ctx.has_password {
        column![
            icon(icons::lock(), 40, AMBER_TEXT),
            text("Vault Not Found").size(18).font(BOLD).color(Color::WHITE),
            text("You need to setup a Master Password in the Settings menu before adding wallets.").size(14).color(TEXT_SECONDARY).align_x(iced::alignment::Horizontal::Center),
            space().height(6),
            button(text("Open Settings").size(13).font(SEMIBOLD)).padding([8, 16]).style(tone_button(Tone::Accent)).on_press(Message::Navigate(Nav::Settings)),
        ]
        .spacing(10)
        .align_x(Alignment::Center)
        .padding([24, 4])
        .into()
    } else if !ctx.unlocked {
        ctx.unlock_form
    } else if st.adding {
        add_form(st)
    } else {
        let q = st.search.trim().to_lowercase();
        let mut list = column![].spacing(12);
        let shown: Vec<&SecureWallet> = ctx.wallets.iter().filter(|w| w.name.to_lowercase().contains(&q) || w.address.to_lowercase().contains(&q)).collect();
        if shown.is_empty() {
            list = list.push(container(text("No wallets found.").size(14).color(TEXT_SECONDARY)).width(Fill).center_x(Fill).padding([40, 0]));
        }
        for w in shown {
            let active = ctx.active.is_some_and(|a| a == w.id || a.eq_ignore_ascii_case(&w.address));
            let public = ctx.public.map(|p| crate::api::auth::is_public(p, w.chain.as_deref(), &w.address));
            list = list.push(wallet_row(st, w, active, ctx.api_key_session, public, if active { ctx.sol } else { None }));
        }
        let mut top = row![text_input("Search by name or address...", &st.search).size(13).padding([8, 12]).style(field).on_input(|v| msg(WalletMsg::Search(v)))].spacing(8);
        if !ctx.api_key_session {
            top = top.push(
                button(row![icon(icons::sparkles(), 14, hex(0x818cf8)), text("+ Add").size(13)].spacing(6).align_y(Alignment::Center))
                    .padding([8, 12])
                    .style(tone_button(Tone::Dark))
                    .on_press(msg(WalletMsg::StartAdd)),
            );
        }
        let mut col = column![].spacing(16);
        if let Some(status) = ctx.lock_status {
            col = col.push(status);
        }
        col = col.push(top);
        if ctx.api_key_session {
            col = col.push(
                container(text("Adding or removing wallets is locked: wallets decide where payments land, so they can only change in a password session.").size(12).color(AMBER_TEXT).line_height(1.45))
                    .padding([9, 11])
                    .style(notice),
            );
        }
        col.push(list).into()
    };

    overlay::drawer(
        column![header, container(space().width(Fill).height(1)).style(theme::rule), scrollable(container(body).padding(24).width(Fill)).height(Fill).style(thin_scroll)],
        420.0,
        Message::CloseWallet,
    )
}

/// "Show private key" (WalletKeyReveal): asks for the master password again, blurred until
/// clicked, gone after 30 seconds.
pub fn reveal_view<'a>(r: &'a Reveal, w: &'a SecureWallet) -> El<'a> {
    let head = row![
        icon(icons::key_round(), 17, AMBER_TEXT),
        text("Private key").size(16).font(BOLD).color(Color::WHITE),
        space().width(Fill),
        button(icon(icons::x(), 18, TEXT_SECONDARY)).padding(0).style(ghost(6.0, Color::TRANSPARENT)).on_press(msg(WalletMsg::RevealClose)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let who = row![text(&w.name).size(12.5).font(BOLD).color(Color::WHITE), text(" · ").size(12.5).color(TEXT_SECONDARY), text(wallets::short(&w.address)).size(12.5).font(Font::MONOSPACE).color(TEXT_SECONDARY)];
    let warn = container(
        row![
            icon(icons::triangle_alert(), 15, hex(0xfca5a5)),
            text("Anyone with this key controls the wallet and everything on it. Never paste it into a website or send it to anyone — Accordo support will never ask for it.").size(12).color(hex(0xfca5a5)).line_height(1.5),
        ]
        .spacing(8),
    )
    .padding([10, 12])
    .style(boxed(rgba(0xef4444, 0.08), rgba(0xef4444, 0.3), 8.0));

    let lower: El = match &r.key {
        None => column![
            text_input("Master password", &r.password)
                .secure(true)
                .id(REVEAL_ID)
                .size(14)
                .padding([11, 12])
                .style(field)
                .on_input(|v| msg(WalletMsg::RevealPassword(v)))
                .on_submit(msg(WalletMsg::RevealSubmit)),
        ]
        .push(r.error.as_ref().map(|e| text(e.clone()).size(12).color(DANGER_TEXT)))
        .push(
            button(center(text(if r.busy { "Checking…" } else { "Show private key" }).size(13).font(SEMIBOLD)).height(18))
                .width(Fill)
                .padding([10, 0])
                .style(tone_button(Tone::Accent))
                .on_press_maybe((!r.busy && !r.password.is_empty()).then(|| msg(WalletMsg::RevealSubmit))),
        )
        .spacing(10)
        .into(),
        Some(key) => {
            let shown: El = if r.shown {
                text(key.to_string()).size(12.5).font(Font::MONOSPACE).color(Color::WHITE).wrapping(text::Wrapping::Glyph).into()
            } else {
                center(row![icon(icons::eye(), 14, Color::WHITE), text("Click to reveal").size(12.5).font(SEMIBOLD).color(Color::WHITE)].spacing(6).align_y(Alignment::Center)).height(36).into()
            };
            column![
                mouse_area(container(shown).width(Fill).padding([12, 14]).style(boxed(rgba(0x000000, 0.35), BORDER, 8.0))).on_press(msg(WalletMsg::RevealShow)).interaction(iced::mouse::Interaction::Pointer),
                row![
                    button(row![icon(icons::copy(), 14, TEXT_BODY), text("Copy").size(13)].spacing(6).align_y(Alignment::Center)).padding([9, 14]).style(tone_button(Tone::Dark)).on_press(msg(WalletMsg::RevealCopy)),
                    space().width(Fill),
                    text(format!("Hides in {}s", r.left)).size(12).color(TEXT_SECONDARY),
                ]
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .into()
        }
    };
    overlay::modal(container(column![head, who, warn, lower].spacing(14)).width(440).padding(20).style(modal), msg(WalletMsg::RevealClose))
}

pub const REVEAL_ID: &str = "wallet-reveal-password";

/// "Remove “name”?" — a sealed key is gone for good unless saved.
pub fn delete_view<'a>(w: &'a SecureWallet) -> El<'a> {
    let sealed = w.vault.parsed().is_some();
    let mut actions = row![].spacing(8);
    if sealed {
        actions = actions.push(button(center(text("Save the key first").size(13)).height(18)).width(Fill).padding([9, 0]).style(tone_button(Tone::Dark)).on_press(msg(WalletMsg::Reveal(w.id.clone()))));
    }
    actions = actions.push(button(center(text("Remove").size(13)).height(18)).width(Fill).padding([9, 0]).style(tone_button(Tone::Danger)).on_press(msg(WalletMsg::DeleteConfirm)));
    overlay::modal(
        container(
            column![
                text(format!("Remove “{}”?", w.name)).size(16).font(BOLD).color(Color::WHITE),
                text(&w.address).size(12.5).font(Font::MONOSPACE).color(TEXT_SECONDARY),
                container(
                    text(if sealed {
                        "Its private key is deleted from your account. If you haven't saved the key (Show private key), anything still on this wallet is lost for good."
                    } else {
                        "This wallet was added by address only — removing it just stops Accordo from showing it."
                    })
                    .size(12.5)
                    .color(hex(0xfca5a5))
                    .line_height(1.5),
                )
                .padding([10, 12])
                .style(boxed(rgba(0xef4444, 0.08), rgba(0xef4444, 0.3), 8.0)),
                actions,
            ]
            .spacing(12),
        )
        .width(400)
        .padding(20)
        .style(modal),
        msg(WalletMsg::DeleteCancel),
    )
}

/// "Load from external wallets": the JSON the offline export script writes (or keys pasted by
/// hand), then a ticked list of the accounts to seal with the master password and save.
pub fn import_view<'a>(im: &'a Import) -> El<'a> {
    let head = row![
        icon(icons::upload(), 17, INDIGO_SOFT),
        text("Import from other wallets").size(16).font(BOLD).color(Color::WHITE),
        space().width(Fill),
        button(icon(icons::x(), 18, TEXT_SECONDARY)).padding(0).style(ghost(6.0, Color::TRANSPARENT)).on_press(msg(WalletMsg::ImportCancel)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut folder_col = column![
        text("Database folder").size(11).color(TEXT_SECONDARY),
        text("Pick the folder the browser keeps this wallet in — the profile (…/google-chrome/Default), its Local Extension Settings, or the wallet's own folder. It is read on a copy, so the browser can stay open.")
            .size(12)
            .color(TEXT_SECONDARY)
            .line_height(1.45),
        button(row![icon(icons::briefcase(), 14, Color::WHITE), text("Choose folder with DB").size(13).font(SEMIBOLD)].spacing(6).align_y(Alignment::Center))
            .padding([9, 14])
            .style(tone_button(Tone::Dark))
            .on_press(msg(WalletMsg::ImportFolder)),
    ]
    .spacing(8);
    if let Some(d) = &im.vault {
        folder_col = folder_col.push(
            row![
                icon(icons::circle_check(), 13, hex(0x34d399)),
                text(format!("{} — {} · {}", d.wallet, d.summary(), wallets::short_address(&d.folder.display().to_string()))).size(11.5).color(TEXT_SECONDARY),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
    }
    let folder_card = container(folder_col).padding([10, 12]).style(boxed(rgba(0xffffff, 0.02), BORDER, 8.0));

    // What the vault says about itself, and the password that opens it. A MetaMask/Rabby vault lets
    // the KDF and cipher be corrected; a Phantom one is two-layer scrypt+secretbox and has nothing
    // to choose.
    let setting = |key: &'static str, value: String| {
        row![text(key).size(11).color(TEXT_SECONDARY), space().width(Fill), text(value).size(11.5).font(Font::MONOSPACE).color(TEXT_BODY)]
            .spacing(8)
            .align_y(Alignment::Center)
    };
    let vault_card: Option<El<'a>> = im.vault.as_ref().map(|d| {
        let mut lines = column![text("Vault key").size(11).color(TEXT_SECONDARY)].spacing(8);
        if let Some(phantom) = &d.phantom {
            lines = lines.push(setting("KDF · cipher", phantom.settings()));
            lines = lines.push(setting("Keys in vault", format!("{}", phantom.count())));
        } else if let Some(v) = &d.passworder {
            lines = lines.push(
                row![
                    text("KDF · HMAC").size(11).color(TEXT_SECONDARY),
                    space().width(Fill),
                    chip("SHA-256", im.hash == crate::wallets::vault_file::Hash::Sha256, WalletMsg::ImportHash(crate::wallets::vault_file::Hash::Sha256)),
                    chip("SHA-512", im.hash == crate::wallets::vault_file::Hash::Sha512, WalletMsg::ImportHash(crate::wallets::vault_file::Hash::Sha512)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
            lines = lines.push(
                row![
                    text("Iterations").size(11).color(TEXT_SECONDARY),
                    space().width(Fill),
                    text_input("600000", &im.iterations)
                        .size(11.5)
                        .font(Font::MONOSPACE)
                        .width(120)
                        .padding([5, 8])
                        .style(field)
                        .on_input(move |t| msg(WalletMsg::ImportIterations(t))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
            lines = lines.push(
                row![
                    text("Cipher").size(11).color(TEXT_SECONDARY),
                    space().width(Fill),
                    chip("AES-256", im.cipher == crate::wallets::vault_file::Cipher::Aes256, WalletMsg::ImportCipher(crate::wallets::vault_file::Cipher::Aes256)),
                    chip("AES-192", im.cipher == crate::wallets::vault_file::Cipher::Aes192, WalletMsg::ImportCipher(crate::wallets::vault_file::Cipher::Aes192)),
                    chip("AES-128", im.cipher == crate::wallets::vault_file::Cipher::Aes128, WalletMsg::ImportCipher(crate::wallets::vault_file::Cipher::Aes128)),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
            lines = lines.push(setting("Sealed", format!("{} B · salt {} B · iv {} B", v.bytes(), v.salt_bytes(), v.iv_bytes())));
        }
        lines = lines.push(
            row![
                text_input("Wallet password", &im.password)
                    .secure(true)
                    .size(13)
                    .padding(10)
                    .style(field)
                    .on_input(move |t| msg(WalletMsg::ImportPassword(t)))
                    .on_submit(msg(WalletMsg::ImportCheck)),
                button(center(text(if im.busy { "Checking…" } else { "Check" }).size(13).font(SEMIBOLD)).height(18))
                    .padding([10, 16])
                    .style(tone_button(Tone::Accent))
                    .on_press_maybe((!im.busy).then(|| msg(WalletMsg::ImportCheck))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        container(lines).padding([10, 12]).style(boxed(rgba(0x6366f1, 0.05), rgba(0x6366f1, 0.3), 8.0)).into()
    });

    let file_card = container(
        column![
            text("Export file").size(11).color(TEXT_SECONDARY),
            text("The script reads the other wallet's vault on your own machine and writes a JSON — pick it here. Accordo never asks for that wallet's password.")
                .size(12)
                .color(TEXT_SECONDARY)
                .line_height(1.45),
            button(row![icon(icons::file_text(), 14, Color::WHITE), text("Choose file…").size(13).font(SEMIBOLD)].spacing(6).align_y(Alignment::Center))
                .padding([9, 14])
                .style(tone_button(Tone::Dark))
                .on_press(msg(WalletMsg::ImportFile)),
        ]
        .spacing(8),
    )
    .padding([10, 12])
    .style(boxed(rgba(0xffffff, 0.02), BORDER, 8.0));

    let paste = column![
        label("Or paste private keys, one per line"),
        container(text_editor(&im.keys).on_action(|a| msg(WalletMsg::ImportKeys(a))).font(Font::MONOSPACE).size(12).height(88).padding(8))
            .width(Fill)
            .style(boxed(rgba(0x000000, 0.25), BORDER, 8.0)),
    ]
    .spacing(4);

    let mut rows = column![].spacing(6);
    for (i, c) in im.found.iter().enumerate() {
        let idx = i;
        rows = rows.push(
            row![
                checkbox(c.picked).size(15).style(tick).on_toggle_maybe((!c.duplicate).then_some(move |_: bool| msg(WalletMsg::ImportToggle(idx)))),
                column![text(&c.name).size(13).color(Color::WHITE), text(&c.address).size(11.5).font(Font::MONOSPACE).color(TEXT_SECONDARY)].spacing(2),
                space().width(Fill),
                c.duplicate.then(|| text("already in your list").size(11).color(FAINT)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    let summary = match im.found.len() {
        0 => "No accounts found yet.".to_string(),
        n => format!("{n} account(s) found, {} selected", im.picked()),
    };
    let found: El = if im.found.is_empty() {
        container(text("Nothing yet — choose a folder and press Check, or paste keys.").size(12.5).color(FAINT)).padding([14, 0]).into()
    } else {
        container(scrollable(rows).height(Length::Fixed(180.0)).style(thin_scroll)).width(Fill).padding([4, 0]).into()
    };

    let actions = row![
        button(center(text("Cancel").size(13)).height(18)).width(Fill).padding([9, 0]).style(tone_button(Tone::Dark)).on_press(msg(WalletMsg::ImportCancel)),
        button(center(text(if im.picked() == 1 { "Import 1 wallet".to_string() } else { format!("Import {} wallets", im.picked()) }).size(13).font(SEMIBOLD)).height(18))
            .width(Fill)
            .padding([9, 0])
            .style(tone_button(Tone::Accent))
            .on_press_maybe((im.picked() > 0).then(|| msg(WalletMsg::ImportCommit))),
    ]
    .spacing(10);

    let mut picks = row![].spacing(8).align_y(Alignment::Center);
    if !im.found.is_empty() {
        picks = picks.push(text(summary).size(12).color(TEXT_SECONDARY)).push(space().width(Fill));
    }
    if !im.found.is_empty() {
        picks = picks.push(link(icons::circle_check(), "All", hex(0xa5b4fc), WalletMsg::ImportAll(true)));
        picks = picks.push(link(icons::x(), "None", MUTED, WalletMsg::ImportAll(false)));
    }
    let mut body = column![head, folder_card].spacing(12);
    if let Some(card) = vault_card {
        body = body.push(card);
    }
    body = body.push(file_card).push(paste);
    if !im.found.is_empty() {
        body = body.push(container(picks).padding([2, 0])).push(found);
    } else {
        body = body.push(found);
    }
    if let Some(e) = &im.error {
        body = body.push(
            container(row![icon(icons::triangle_alert(), 14, hex(0xfca5a5)), text(e.clone()).size(12).color(hex(0xfca5a5)).line_height(1.4)].spacing(8))
                .padding([9, 11])
                .style(boxed(rgba(0xef4444, 0.08), rgba(0xef4444, 0.3), 8.0)),
        );
    }
    body = body.push(actions);
    overlay::modal(container(body).width(520).padding(20).style(modal), msg(WalletMsg::ImportCancel))
}

#[cfg(test)]
mod tests {
    /// The import modal: a phrase from the file, an account already in the list, and the view built.
    #[test]
    fn import_previews_the_phrase_and_marks_duplicates() {
        let mut im = super::Import::new(vec!["0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266".into()]);
        im.source = "MetaMask".into();
        im.seed = zeroize::Zeroizing::new("test test test test test test test test test test test junk".into());
        im.derive = 3;
        im.scan();
        assert_eq!(im.found.len(), 3);
        assert_eq!(im.found[0].name, "MetaMask 1");
        assert_eq!(im.found[0].address, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        assert!(im.found[0].duplicate && !im.found[0].picked, "an address already in the list can't be imported twice");
        assert!(im.found[1].picked && !im.found[1].duplicate);
        assert_eq!(im.picked(), 2);
        let _ = super::import_view(&im);
    }

    /// Pasted keys: the address comes from the key, the same line twice is one account, junk is reported.
    #[test]
    fn pasted_keys_are_matched_deduped_and_reported() {
        let key = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        let mut im = super::Import::new(Vec::new());
        im.keys = iced::widget::text_editor::Content::with_text(&format!("{key}\nnot a key\n{key}\n"));
        im.scan();
        assert_eq!(im.found.len(), 1);
        assert_eq!(im.found[0].address, "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        assert!(im.error.as_deref().is_some_and(|e| e.starts_with("1 pasted line")));
        let _ = super::import_view(&im);
    }

    /// The script's file: its phrase and keys land in the preview; a foreign JSON is refused.
    #[test]
    fn an_export_file_is_loaded() {
        let path = std::env::temp_dir().join("accordo_wallet_import_test.json");
        std::fs::write(
            &path,
            r#"{"accordo_wallet_import":1,"source":"Rabby","seed":"test test test test test test test test test test test junk","derive":2,
               "private_keys":["0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"]}"#,
        )
        .unwrap();
        let mut im = super::Import::new(Vec::new());
        im.load_file(&path).unwrap();
        assert_eq!(im.source, "Rabby");
        assert_eq!(im.found.len(), 2, "one account derived from the phrase, one key");
        assert_eq!(im.picked(), 2);
        let _ = std::fs::remove_file(&path);

        std::fs::write(&path, r#"{"hello":"world"}"#).unwrap();
        let mut other = super::Import::new(Vec::new());
        assert!(other.load_file(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    /// The vault settings card (KDF, iterations, password, Check) draws with a vault on screen.
    #[test]
    fn the_modal_draws_the_vault_settings() {
        let mut im = super::Import::new(Vec::new());
        im.vault = Some(crate::wallets::vault_file::Detected {
            wallet: "MetaMask",
            folder: std::path::PathBuf::from("/tmp/mm"),
            passworder: Some(crate::wallets::vault_file::Vault { data: "AA==".into(), iv: "AA==".into(), salt: "AA==".into(), iterations: 600_000, algorithm: "PBKDF2".into() }),
            phantom: None,
            names: Vec::new(),
        });
        im.iterations = "600000".into();
        im.busy = true;
        let _ = super::import_view(&im);
        assert_eq!(im.iterations, "600000");
    }

    /// Solana addresses are base58: they must not all collapse into the same picture.
    #[test]
    fn identicons_differ_for_base58_addresses() {
        let a = super::identicon_svg("25jrwTsXY94FtJvsnDpfH8vTnDHHvNzwRGJqX6wKnEJ3");
        let b = super::identicon_svg("2Wgwebm6HzmF9u4Rcv3B9mU3uy92XQ9hHkwtwvXUGHoP");
        assert_ne!(a, b);
        assert_eq!(a, super::identicon_svg(" 25jrwTsXY94FtJvsnDpfH8vTnDHHvNzwRGJqX6wKnEJ3 "));
    }

    #[test]
    fn identicon_is_stable() {
        let a = super::identicon_svg("0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266");
        assert_eq!(a, super::identicon_svg("0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266"));
        assert!(a.contains("<rect"));
        assert_eq!(super::hsl(0.0, 1.0, 0.5), "#ff0000");
    }
}
