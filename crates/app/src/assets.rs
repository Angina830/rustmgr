//! Embedded typography (`Inter`, `JetBrains Mono`) and custom Lucide SVG icon assets
//! unified with `gpui-component-assets` via a composite [`gpui::AssetSource`].

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui::{App, AssetSource, FontFeatures, Result, SharedString, Styled};
use gpui_component::IconNamed;

/// Embedded variable `Inter` UI typeface (weights 100–900, optical size, Latin + Cyrillic).
const FONT_INTER: &[u8] = include_bytes!("../assets/fonts/Inter.ttf");
/// Embedded variable `JetBrains Mono` typeface for technical identifiers (PID, paths).
const FONT_JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");
/// Embedded crisp 64x64 application brand mark PNG for UI chrome (title bar, dialogs).
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icons/rustmgr_64.png");

/// Asset path for the embedded application icon PNG served by [`AppAssets`].
pub const APP_ICON_PNG_PATH: &str = "rustmgr/app-icon.png";

/// Primary UI font family name registered via [`register_embedded_fonts`].
pub const UI_FONT_FAMILY: &str = "Inter";
/// Monospace font family name registered via [`register_embedded_fonts`].
pub const MONO_FONT_FAMILY: &str = "JetBrains Mono";

/// OpenType features enabling crisp tabular numerals (`tnum`) and clean `l` glyph (`cv05`)
/// so live metrics and table columns never shift horizontally as digits change.
/// Cached in a `OnceLock` so calling it in table rows performs zero heap allocations.
#[must_use]
pub fn tabular_font_features() -> FontFeatures {
    static TABULAR: OnceLock<FontFeatures> = OnceLock::new();
    TABULAR
        .get_or_init(|| {
            FontFeatures(Arc::new(vec![
                ("tnum".to_string(), 1),
                ("cv05".to_string(), 1),
            ]))
        })
        .clone()
}

/// Extension trait adding `.font_features(...)` to any GPUI [`Styled`] element
/// without overwriting its inherited font family or weight.
pub trait TabularStyled: Styled {
    fn font_features(mut self, features: FontFeatures) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_features = Some(features);
        self
    }
}

impl<T: Styled> TabularStyled for T {}

/// Registers the bundled `Inter` and `JetBrains Mono` fonts into GPUI's DirectWrite text system.
pub fn register_embedded_fonts(cx: &App) {
    let fonts = vec![
        Cow::Borrowed(FONT_INTER),
        Cow::Borrowed(FONT_JETBRAINS_MONO),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(error = %err, "failed to load embedded UI fonts; falling back to system fonts");
    }
}

/// Custom Lucide-style SVG icons complementing `gpui_component::IconName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIcon {
    Activity,
    AppWindow,
    Clock,
    Columns,
    Cpu,
    Download,
    FileLock,
    Filter,
    FolderTree,
    Gauge,
    Globe,
    Gpu,
    HardDrive,
    KeyRound,
    Keyboard,
    Layers,
    Leaf,
    List,
    ListTree,
    Maximize2,
    Memory,
    Minimize2,
    Package,
    Pause,
    Pin,
    Play,
    Power,
    RefreshCw,
    Rocket,
    Server,
    Shield,
    ShieldCheck,
    ShieldUac,
    Sliders,
    Terminal,
    Users,
    Wifi,
}

impl AppIcon {
    pub const ALL: [Self; 37] = [
        Self::Activity,
        Self::AppWindow,
        Self::Clock,
        Self::Columns,
        Self::Cpu,
        Self::Download,
        Self::FileLock,
        Self::Filter,
        Self::FolderTree,
        Self::Gauge,
        Self::Globe,
        Self::Gpu,
        Self::HardDrive,
        Self::KeyRound,
        Self::Keyboard,
        Self::Layers,
        Self::Leaf,
        Self::List,
        Self::ListTree,
        Self::Maximize2,
        Self::Memory,
        Self::Minimize2,
        Self::Package,
        Self::Pause,
        Self::Pin,
        Self::Play,
        Self::Power,
        Self::RefreshCw,
        Self::Rocket,
        Self::Server,
        Self::Shield,
        Self::ShieldCheck,
        Self::ShieldUac,
        Self::Sliders,
        Self::Terminal,
        Self::Users,
        Self::Wifi,
    ];
}

impl IconNamed for AppIcon {
    fn path(self) -> SharedString {
        match self {
            Self::Activity => "rustmgr/activity.svg",
            Self::AppWindow => "rustmgr/app-window.svg",
            Self::Clock => "rustmgr/clock.svg",
            Self::Columns => "rustmgr/columns.svg",
            Self::Cpu => "rustmgr/cpu.svg",
            Self::Download => "rustmgr/download.svg",
            Self::FileLock => "rustmgr/file-lock.svg",
            Self::Filter => "rustmgr/filter.svg",
            Self::FolderTree => "rustmgr/folder-tree.svg",
            Self::Gauge => "rustmgr/gauge.svg",
            Self::Globe => "rustmgr/globe.svg",
            Self::Gpu => "rustmgr/gpu.svg",
            Self::HardDrive => "rustmgr/hard-drive.svg",
            Self::KeyRound => "rustmgr/key-round.svg",
            Self::Keyboard => "rustmgr/keyboard.svg",
            Self::Layers => "rustmgr/layers.svg",
            Self::Leaf => "rustmgr/leaf.svg",
            Self::List => "rustmgr/list.svg",
            Self::ListTree => "rustmgr/list-tree.svg",
            Self::Maximize2 => "rustmgr/maximize-2.svg",
            Self::Memory => "rustmgr/memory.svg",
            Self::Minimize2 => "rustmgr/minimize-2.svg",
            Self::Package => "rustmgr/package.svg",
            Self::Pause => "rustmgr/pause.svg",
            Self::Pin => "rustmgr/pin.svg",
            Self::Play => "rustmgr/play.svg",
            Self::Power => "rustmgr/power.svg",
            Self::RefreshCw => "rustmgr/refresh-cw.svg",
            Self::Rocket => "rustmgr/rocket.svg",
            Self::Server => "rustmgr/server.svg",
            Self::Shield => "rustmgr/shield.svg",
            Self::ShieldCheck => "rustmgr/shield-check.svg",
            Self::ShieldUac => "rustmgr/shield-uac.svg",
            Self::Sliders => "rustmgr/sliders.svg",
            Self::Terminal => "rustmgr/terminal.svg",
            Self::Users => "rustmgr/users.svg",
            Self::Wifi => "rustmgr/wifi.svg",
        }
        .into()
    }
}

fn custom_svg(path: &str) -> Option<&'static [u8]> {
    match path {
        "rustmgr/activity.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/></svg>"#,
        ),
        "rustmgr/app-window.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><path d="M10 4v4"/><path d="M2 8h20"/><path d="M6 4v4"/></svg>"#,
        ),
        "rustmgr/clock.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/></svg>"#,
        ),
        "rustmgr/columns.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/><path d="M15 3v18"/></svg>"#,
        ),
        "rustmgr/cpu.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="16" height="16" x="4" y="4" rx="2"/><rect width="6" height="6" x="9" y="9" rx="1"/><path d="M15 2v2"/><path d="M15 20v2"/><path d="M2 15h2"/><path d="M2 9h2"/><path d="M20 15h2"/><path d="M20 9h2"/><path d="M9 2v2"/><path d="M9 20v2"/></svg>"#,
        ),
        "rustmgr/download.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/></svg>"#,
        ),
        "rustmgr/file-lock.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><rect width="8" height="5" x="8" y="13" rx="1"/><path d="M10 13v-2a2 2 0 1 1 4 0v2"/></svg>"#,
        ),
        "rustmgr/filter.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3"/></svg>"#,
        ),
        "rustmgr/folder-tree.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z"/><path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z"/><path d="M3 5a2 2 0 0 0 2 2h3"/><path d="M3 3v13a2 2 0 0 0 2 2h3"/></svg>"#,
        ),
        "rustmgr/gauge.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12 14 4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/></svg>"#,
        ),
        "rustmgr/globe.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/></svg>"#,
        ),
        "rustmgr/gpu.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="12" x="3" y="5" rx="2"/><circle cx="9.5" cy="11" r="2.5"/><path d="M15 9h3"/><path d="M15 13h3"/><path d="M7 17v2"/><path d="M17 17v2"/></svg>"#,
        ),
        "rustmgr/hard-drive.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="22" x2="2" y1="12" y2="12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><line x1="6" x2="6.01" y1="16" y2="16"/><line x1="10" x2="10.01" y1="16" y2="16"/></svg>"#,
        ),
        "rustmgr/key-round.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z"/><circle cx="16.5" cy="7.5" r=".5" fill="currentColor"/></svg>"#,
        ),
        "rustmgr/keyboard.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/></svg>"#,
        ),
        "rustmgr/layers.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z"/><path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65"/><path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65"/></svg>"#,
        ),
        "rustmgr/leaf.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 20A7 7 0 0 1 9.8 6.1C15.5 5 17 4.48 19 2c1 2 2 4.18 2 8 0 5.5-4.78 10-10 10Z"/><path d="M2 21c0-3 1.85-5.36 5.08-6C9.5 14.52 12 13 13 12"/></svg>"#,
        ),
        "rustmgr/list.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12h.01"/><path d="M3 18h.01"/><path d="M3 6h.01"/><path d="M8 12h13"/><path d="M8 18h13"/><path d="M8 6h13"/></svg>"#,
        ),
        "rustmgr/list-tree.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12h-8"/><path d="M21 6H8"/><path d="M21 18h-8"/><path d="M3 6v4c0 1.1.9 2 2 2h3"/><path d="M3 10v6c0 1.1.9 2 2 2h3"/></svg>"#,
        ),
        "rustmgr/maximize-2.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" x2="14" y1="3" y2="10"/><line x1="3" x2="10" y1="21" y2="14"/></svg>"#,
        ),
        "rustmgr/memory.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="10" x="2" y="6" rx="2"/><path d="M6 16v3"/><path d="M10 16v3"/><path d="M14 16v3"/><path d="M18 16v3"/><path d="M7 10v2"/><path d="M12 10v2"/><path d="M17 10v2"/></svg>"#,
        ),
        "rustmgr/minimize-2.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 14 10 14 10 20"/><polyline points="20 10 14 10 14 4"/><line x1="14" x2="21" y1="10" y2="3"/><line x1="3" x2="10" y1="21" y2="14"/></svg>"#,
        ),
        "rustmgr/package.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z"/><path d="M12 22V12"/><path d="m3.3 7 7.703 4.734a2 2 0 0 0 1.994 0L20.7 7"/></svg>"#,
        ),
        "rustmgr/pause.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/></svg>"#,
        ),
        "rustmgr/pin.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></svg>"#,
        ),
        "rustmgr/play.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 3 20 12 6 21 6 3"/></svg>"#,
        ),
        "rustmgr/power.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2v10"/><path d="M18.4 6.6a9 9 0 1 1-12.77.04"/></svg>"#,
        ),
        "rustmgr/refresh-cw.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/></svg>"#,
        ),
        "rustmgr/rocket.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09z"/><path d="m12 15-3-3a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-6 11a22.35 22.35 0 0 1-4 2z"/><path d="M9 12H4s.55-3.03 2-4c1.62-1.08 5 0 5 0"/><path d="M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5"/></svg>"#,
        ),
        "rustmgr/server.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="8" x="2" y="2" rx="2" ry="2"/><rect width="20" height="8" x="2" y="14" rx="2" ry="2"/><line x1="6" x2="6.01" y1="6" y2="6"/><line x1="6" x2="6.01" y1="18" y2="18"/></svg>"#,
        ),
        "rustmgr/shield.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/></svg>"#,
        ),
        "rustmgr/shield-check.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/></svg>"#,
        ),
        "rustmgr/shield-uac.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path fill="currentColor" stroke="none" d="M12 4.5C10.2 5.7 8 6.6 6 6.8V12h6V4.5Z"/><path fill="currentColor" stroke="none" d="M12 12h6v1c0 3.4-2.2 5.4-6 6.8V12Z"/></svg>"#,
        ),
        "rustmgr/sliders.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/></svg>"#,
        ),
        "rustmgr/terminal.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" x2="20" y1="19" y2="19"/></svg>"#,
        ),
        "rustmgr/users.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>"#,
        ),
        "rustmgr/wifi.svg" => Some(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h.01"/><path d="M2 8.82a15 15 0 0 1 20 0"/><path d="M5 12.859a10 10 0 0 1 14 0"/><path d="M8.5 16.429a5 5 0 0 1 7 0"/></svg>"#,
        ),
        _ => None,
    }
}

/// Composite GPUI [`AssetSource`] serving custom `rustmgr/*` SVG icons and delegating all
/// standard `icons/*.svg` assets to `gpui_component_assets::Assets`.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON_PNG_PATH {
            return Ok(Some(Cow::Borrowed(APP_ICON_PNG)));
        }
        if let Some(bytes) = custom_svg(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_component_assets::Assets.list(path)?;
        if path.is_empty() || "rustmgr/".starts_with(path) || path.starts_with("rustmgr/") {
            if APP_ICON_PNG_PATH.starts_with(path) {
                items.push(SharedString::from(APP_ICON_PNG_PATH));
            }
            for icon in AppIcon::ALL {
                let p = icon.path();
                if p.starts_with(path) {
                    items.push(p);
                }
            }
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_custom_svg_icons_load_valid_svg_markup() {
        let assets = AppAssets;
        for icon in AppIcon::ALL {
            let bytes = assets
                .load(icon.path().as_ref())
                .expect("asset load succeeds")
                .expect("icon bytes present");
            let text = std::str::from_utf8(&bytes).expect("utf-8 svg");
            assert!(text.starts_with("<svg ") && text.ends_with("</svg>"));
        }
    }

    #[test]
    fn embedded_app_icon_png_loads_valid_png() {
        let assets = AppAssets;
        let bytes = assets
            .load(APP_ICON_PNG_PATH)
            .expect("app icon asset load succeeds")
            .expect("app icon bytes present");
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn embedded_fonts_have_valid_truetype_headers() {
        assert!(FONT_INTER.len() > 100_000);
        assert!(FONT_JETBRAINS_MONO.len() > 50_000);
        // TrueType sfnt version tag: 0x00010000
        assert_eq!(&FONT_INTER[0..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(&FONT_JETBRAINS_MONO[0..4], &[0x00, 0x01, 0x00, 0x00]);
    }
}
