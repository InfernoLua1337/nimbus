use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FontPreset {
    /// Golos Text (4 веса — эталонная резкая кириллица для интерфейсов)
    #[default]
    GolosText,
    /// Inter (4 веса — максимально близок к Söhne на сайте SoundCloud)
    Inter,
    /// Manrope (мягкий современный геометрический гротеск)
    Manrope,
    /// Onest (чистый скандинавский гротеск с эталонной кириллицей)
    Onest,
    /// Пользовательский .TTF / .OTF с диска
    CustomTtf,
    SegoeUi,
    Bahnschrift,
    Calibri,
    Consolas,
}

impl FontPreset {
    pub fn is_available(self) -> bool {
        true
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::GolosText => "Golos Text",
            Self::Inter => "Inter (SoundCloud)",
            Self::Manrope => "Manrope",
            Self::Onest => "Onest",
            Self::CustomTtf => crate::i18n::loc("Custom TTF", "Свой TTF"),
            Self::SegoeUi => "Segoe UI",
            Self::Bahnschrift => "Bahnschrift",
            Self::Calibri => "Calibri",
            Self::Consolas => "Consolas",
        }
    }
}

/// Главный переключатель режима дизайна (2 крупные карточки в Настройках).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiMode {
    /// Legacy monochrome SoundCloud layout.
    SoundCloudClassic,
    /// Single unified flagship style: Yandex Music warmth × Liquid Glass.
    #[default]
    CustomGlassStudio,
}

/// Палитра внутри классического режима SoundCloud (Карточка 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ClassicVariant {
    /// Актуальная тёмная тема soundcloud.com (по умолчанию на сайте: #121212 + #303030 + #FFF).
    #[default]
    Dark,
    /// Светлая тема soundcloud.com (#FFFFFF + #F3F3F3 + #121212).
    Light,
}

/// Тип системной прозрачности окна Windows DWM во 2-м режиме.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DwmBackdrop {
    Acrylic,
    Mica,
    Transparent,
    Solid,
}

impl DwmBackdrop {
    pub fn title(self) -> &'static str {
        match self {
            Self::Acrylic => "Acrylic",
            Self::Mica => "Mica",
            Self::Transparent => crate::i18n::loc("Glass", "Стекло"),
            Self::Solid => crate::i18n::loc("Solid", "Плотный"),
        }
    }
}

/// Плотность и стиль карточек треков во 2-м режиме.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardDensity {
    Grid,
    WideWave,
    CompactRows,
}

impl CardDensity {
    pub fn title(self) -> &'static str {
        match self {
            Self::Grid => crate::i18n::loc("Grid", "Плитка"),
            Self::WideWave => crate::i18n::loc("Waves", "Волны"),
            Self::CompactRows => crate::i18n::loc("List", "Список"),
        }
    }
}

/// Стиль отрисовки звуковой волны.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaveStyle {
    ClassicBars,
    MirroredBars,
    NeonCurve,
    LiveFftSpectrum,
}

impl WaveStyle {
    pub fn title(self) -> &'static str {
        match self {
            Self::ClassicBars => "SoundCloud",
            Self::MirroredBars => crate::i18n::loc("Mirrored", "Зеркальная"),
            Self::NeonCurve => crate::i18n::loc("Line", "Линия"),
            Self::LiveFftSpectrum => crate::i18n::loc("FFT Spectrum", "FFT Спектр"),
        }
    }
}

/// Положение навигационного дока во 2-м режиме.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockPos {
    Left,
    IconsOnlyLeft,
    Right,
    Top,
    Bottom,
}

impl DockPos {
    pub fn title(self) -> &'static str {
        match self {
            Self::Left => crate::i18n::loc("Left", "Слева"),
            Self::IconsOnlyLeft => crate::i18n::loc("Icons", "Иконки"),
            Self::Right => crate::i18n::loc("Right", "Справа"),
            Self::Top => crate::i18n::loc("Top", "Сверху"),
            Self::Bottom => crate::i18n::loc("Bottom", "Снизу"),
        }
    }
}

/// Стиль и положение плеера во 2-м режиме.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerStyle {
    FloatingIsland,
    FullBottomBar,
    CornerCapsule,
    TopBar,
}

impl PlayerStyle {
    pub fn title(self) -> &'static str {
        match self {
            Self::FloatingIsland => crate::i18n::loc("Island", "Остров"),
            Self::FullBottomBar => crate::i18n::loc("Bar", "Полоса"),
            Self::CornerCapsule => crate::i18n::loc("Capsule", "Капсула"),
            Self::TopBar => crate::i18n::loc("Top", "Сверху"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HomeSection {
    ShelvesAndCharts,
    StreamPreview,
    LikesQuickRow,
    OfflineReady,
}

impl HomeSection {
    pub fn title(self) -> &'static str {
        match self {
            Self::ShelvesAndCharts => crate::i18n::loc("Mixes & charts", "Подборки и тренды"),
            Self::StreamPreview => crate::i18n::loc("New from following", "Свежее из подписок"),
            Self::LikesQuickRow => crate::i18n::loc("Recent likes", "Недавние лайки"),
            Self::OfflineReady => crate::i18n::loc("Offline on PC", "Оффлайн на ПК"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetVisibility {
    pub show_waveform_comments: bool,
    pub show_right_sidebar: bool,
    pub show_live_spectrum_bg: bool,
    pub show_track_stats: bool,
    pub show_genre_badges: bool,
    pub show_ambient_glow: bool,
    pub show_net_status_pill: bool,
}

impl Default for WidgetVisibility {
    fn default() -> Self {
        Self {
            show_waveform_comments: true,
            show_right_sidebar: true,
            show_live_spectrum_bg: false,
            show_track_stats: true,
            show_genre_badges: false,
            show_ambient_glow: true,
            show_net_status_pill: true,
        }
    }
}

/// Type of background wallpaper behind the glass UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum WallpaperKind {
    /// Default Nimbus living backdrop (D3D11 silk shader on Windows, calm tinted surface on Linux).
    #[default]
    Default,
    /// Built-in cross-platform animated gradient/aurora preset.
    ShaderPreset,
    /// Local or server-cached static image (PNG / JPEG / WebP / GIF).
    Image,
    /// Local or server-cached live MP4 video wallpaper (H.264 / MP4).
    VideoMp4,
}

/// Built-in procedural backdrop presets (zero RAM/CPU overhead, cross-platform).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BackdropPreset {
    #[default]
    Silk,
    Aurora,
    Ember,
    Ocean,
    Midnight,
    Minimal,
}

impl BackdropPreset {
    pub const ALL: &'static [Self] = &[
        Self::Silk,
        Self::Aurora,
        Self::Ember,
        Self::Ocean,
        Self::Midnight,
        Self::Minimal,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Silk => "Silk",
            Self::Aurora => "Aurora",
            Self::Ember => "Ember",
            Self::Ocean => "Ocean",
            Self::Midnight => "Midnight",
            Self::Minimal => "Minimal",
        }
    }

    /// Returns `(top_left, bottom_right, glow_accent)` RGB stops for cross-platform rendering.
    pub fn colors(self, is_light: bool) -> ([u8; 3], [u8; 3], [u8; 3]) {
        if is_light {
            match self {
                Self::Silk => ([238, 241, 247], [228, 232, 242], [140, 168, 224]),
                Self::Aurora => ([226, 244, 240], [234, 228, 248], [98, 204, 178]),
                Self::Ember => ([250, 234, 226], [244, 224, 232], [242, 132, 92]),
                Self::Ocean => ([222, 238, 250], [230, 234, 248], [86, 162, 238]),
                Self::Midnight => ([226, 228, 242], [218, 222, 236], [116, 108, 212]),
                Self::Minimal => ([242, 242, 244], [236, 236, 238], [180, 180, 184]),
            }
        } else {
            match self {
                Self::Silk => ([14, 16, 22], [10, 11, 16], [78, 96, 148]),
                Self::Aurora => ([8, 20, 22], [14, 12, 28], [46, 188, 152]),
                Self::Ember => ([24, 11, 10], [16, 10, 18], [228, 98, 52]),
                Self::Ocean => ([7, 16, 30], [10, 12, 24], [52, 142, 232]),
                Self::Midnight => ([10, 9, 22], [6, 8, 16], [122, 92, 220]),
                Self::Minimal => ([14, 14, 16], [10, 10, 12], [68, 68, 72]),
            }
        }
    }
}

/// Portable wallpaper configuration attached to a theme.
/// Local filesystem paths are always stripped on share-code export and server upload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallpaperConfig {
    #[serde(default)]
    pub kind: WallpaperKind,
    #[serde(default)]
    pub shader_preset: BackdropPreset,
    /// Local path on the user's machine (never exported in share codes or uploaded as raw path).
    #[serde(default)]
    pub local_path: Option<String>,
    /// Content SHA-256 hex (used to deduplicate and locate cached wallpapers safely).
    #[serde(default)]
    pub sha256: Option<String>,
    /// File extension of the wallpaper asset (`mp4`, `png`, `jpg`, `webp`, `gif`).
    #[serde(default)]
    pub asset_ext: Option<String>,
    /// Optional server asset ID when hosted on `rc-jam-server` for automatic download.
    #[serde(default)]
    pub server_asset_id: Option<String>,
    /// Dark/light readability scrim painted above the wallpaper (0.0 ..= 0.88).
    #[serde(default = "default_wallpaper_scrim")]
    pub scrim_opacity: f32,
    /// Visual dim/softness tint applied on top of video/image wallpapers (0.0 ..= 1.0).
    #[serde(default)]
    pub dim_strength: f32,
    /// Whether live wallpaper motion pauses when the window loses focus.
    #[serde(default = "default_true_theme")]
    pub pause_unfocused: bool,
    /// Playback speed multiplier for animated shader / MP4 live wallpapers (0.25 ..= 2.0).
    #[serde(default = "default_one_f32")]
    pub playback_rate: f32,
}

fn default_wallpaper_scrim() -> f32 {
    0.42
}

fn default_one_f32() -> f32 {
    1.0
}

fn default_schema_version() -> u32 {
    2
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            kind: WallpaperKind::Default,
            shader_preset: BackdropPreset::Silk,
            local_path: None,
            sha256: None,
            asset_ext: None,
            server_asset_id: None,
            scrim_opacity: default_wallpaper_scrim(),
            dim_strength: 0.0,
            pause_unfocused: true,
            playback_rate: 1.0,
        }
    }
}

impl WallpaperConfig {
    pub fn sanitize(&mut self) {
        let finite_or = |v: f32, def: f32, lo: f32, hi: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        self.scrim_opacity = finite_or(self.scrim_opacity, default_wallpaper_scrim(), 0.0, 0.88);
        self.dim_strength = finite_or(self.dim_strength, 0.0, 0.0, 1.0);
        self.playback_rate = finite_or(self.playback_rate, 1.0, 0.25, 2.0);
        if let Some(ref ext) = self.asset_ext {
            let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            let allowed = matches!(clean.as_str(), "mp4" | "png" | "jpg" | "jpeg" | "webp" | "gif");
            self.asset_ext = if allowed { Some(clean) } else { None };
        }
        if let Some(ref h) = self.sha256 {
            let clean = h.trim().to_ascii_lowercase();
            let ok = clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit());
            self.sha256 = if ok { Some(clean) } else { None };
        }
        if let Some(ref id) = self.server_asset_id {
            let clean = id.trim();
            let ok = !clean.is_empty()
                && clean.len() <= 64
                && clean
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            self.server_asset_id = if ok { Some(clean.to_string()) } else { None };
        }
    }

    /// Resolves a safe local cache path inside `themes_dir/wallpapers/<sha256>.<ext>` when present.
    pub fn cached_file_name(&self) -> Option<String> {
        let hash = self.sha256.as_deref()?;
        let ext = self.asset_ext.as_deref()?;
        Some(format!("{hash}.{ext}"))
    }
}

/// Validates and normalizes a short server theme key (`THM-XXXXX` or bare 5-8 char alphanumeric).
pub fn normalize_theme_key(input: &str) -> Option<String> {
    let cleaned: String = input
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let suffix = cleaned.strip_prefix("THM").unwrap_or(&cleaned);
    if (4..=10).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(format!("THM-{suffix}"))
    } else {
        None
    }
}

/// Полная сериализуемая конфигурация 2-го режима (`Obsidian / Apple / Arc Glass Studio`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomStudioConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub preset_name: String,
    #[serde(default)]
    pub shared_key: Option<String>,
    #[serde(default)]
    pub use_custom_colors: bool,
    #[serde(default)]
    pub is_light_base: bool,
    pub dynamic_album_accent: bool,
    pub accent_color: [u8; 4],
    pub secondary_accent: [u8; 4],
    pub bg_tint: [u8; 4],
    pub card_tint: [u8; 4],
    pub text_primary: [u8; 4],
    pub text_secondary: [u8; 4],
    pub blur_strength: f32,
    pub panel_opacity: f32,
    pub border_opacity: f32,
    pub frost_grain: f32,
    pub glow_intensity: f32,
    pub animation_speed: f32,
    pub dwm_backdrop: DwmBackdrop,
    pub custom_wallpaper: Option<String>,
    #[serde(default)]
    pub wallpaper: WallpaperConfig,
    pub card_rounding: f32,
    pub button_rounding: f32,
    pub panel_gap: f32,
    pub card_density: CardDensity,
    #[serde(default)]
    pub font_preset: FontPreset,
    pub font_scale: f32,
    pub custom_font_path: Option<String>,
    pub wave_style: WaveStyle,
    pub dock_position: DockPos,
    pub player_style: PlayerStyle,
    pub widgets: WidgetVisibility,
    pub section_order: Vec<HomeSection>,
    #[serde(default = "default_true_theme")]
    pub card_hover_lift: bool,
    #[serde(default = "default_true_theme")]
    pub rounded_artwork: bool,
    #[serde(default)]
    pub compact_player: bool,
    #[serde(default = "default_sidebar_w")]
    pub sidebar_width: f32,
    #[serde(default)]
    pub sidebar_inset: f32,
    #[serde(default = "default_sidebar_row_height")]
    pub sidebar_row_height: f32,
}

fn default_true_theme() -> bool {
    true
}

fn default_sidebar_row_height() -> f32 {
    36.0
}

fn default_sidebar_w() -> f32 {
    216.0
}

impl Default for CustomStudioConfig {
    fn default() -> Self {
        Self::preset_obsidian_arc()
    }
}

impl CustomStudioConfig {
    /// Unified flagship preset: Dark — Apple Liquid Glass × Yandex Music Desktop.
    pub fn preset_obsidian_arc() -> Self {
        Self::preset_new_dark()
    }

    /// Canonical `Dark` theme.
    pub fn preset_new_dark() -> Self {
        Self {
            schema_version: 2,
            preset_name: "Dark".to_string(),
            shared_key: None,
            use_custom_colors: false,
            is_light_base: false,
            dynamic_album_accent: false,
            accent_color: [245, 245, 245, 255],
            secondary_accent: [148, 148, 148, 255],
            bg_tint: [14, 14, 14, 255],
            card_tint: [26, 26, 26, 210],
            text_primary: [245, 245, 245, 255],
            text_secondary: [176, 176, 176, 255],
            blur_strength: 0.85,
            panel_opacity: 0.72,
            border_opacity: 0.08,
            frost_grain: 0.12,
            glow_intensity: 0.42,
            animation_speed: 1.0,
            dwm_backdrop: DwmBackdrop::Acrylic,
            custom_wallpaper: None,
            wallpaper: WallpaperConfig::default(),
            card_rounding: 12.0,
            button_rounding: 12.0,
            panel_gap: 16.0,
            card_density: CardDensity::Grid,
            font_preset: FontPreset::GolosText,
            font_scale: 1.0,
            custom_font_path: None,
            wave_style: WaveStyle::ClassicBars,
            dock_position: DockPos::Top,
            player_style: PlayerStyle::FloatingIsland,
            widgets: WidgetVisibility::default(),
            section_order: vec![
                HomeSection::ShelvesAndCharts,
                HomeSection::StreamPreview,
                HomeSection::LikesQuickRow,
                HomeSection::OfflineReady,
            ],
            card_hover_lift: true,
            rounded_artwork: true,
            compact_player: false,
            sidebar_width: 216.0,
            sidebar_inset: 0.0,
            sidebar_row_height: default_sidebar_row_height(),
        }
    }

    /// Canonical `Light` theme — airy sculpted pearl-ice canvas with crisp frosted glass.
    pub fn preset_new_light() -> Self {
        let mut s = Self::preset_new_dark();
        s.preset_name = "Light".to_string();
        s.is_light_base = true;
        s.accent_color = [24, 24, 24, 255];
        s.secondary_accent = [132, 132, 132, 255];
        s.bg_tint = [240, 240, 240, 255];
        s.card_tint = [255, 255, 255, 214];
        s.text_primary = [20, 20, 20, 255];
        s.text_secondary = [88, 88, 88, 255];
        s.border_opacity = 0.10;
        s.glow_intensity = 0.36;
        s
    }

    pub fn preset_vision_monochrome() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Vision Monochrome".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [255, 255, 255, 255];
        s.secondary_accent = [180, 184, 196, 255];
        s.bg_tint = [14, 14, 16, 200];
        s.card_tint = [32, 33, 38, 130];
        s.panel_opacity = 0.50;
        s.border_opacity = 0.16;
        s.glow_intensity = 0.35;
        s.dwm_backdrop = DwmBackdrop::Mica;
        s.font_preset = FontPreset::Manrope;
        s.card_rounding = 18.0;
        s
    }

    pub fn preset_amoled_pure() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "AMOLED Pure".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [239, 104, 111, 255];
        s.secondary_accent = s.accent_color;
        s.bg_tint = [12, 12, 14, 255];
        s.card_tint = [24, 24, 28, 235];
        s.blur_strength = 0.45;
        s.panel_opacity = 0.90;
        s.glow_intensity = 0.28;
        s.dwm_backdrop = DwmBackdrop::Solid;
        s.card_rounding = 10.0;
        s.card_density = CardDensity::WideWave;
        s.player_style = PlayerStyle::FloatingIsland;
        s
    }

    pub fn update_amoled_palette(&mut self) {
        if self.preset_name != "AMOLED Pure" {
            return;
        }
        let current = Self::preset_amoled_pure();
        if matches!(self.accent_color, [255, 85, 0, 255] | [255, 0, 0, 255]) {
            self.accent_color = current.accent_color;
        }
        if self.secondary_accent == [255, 130, 60, 255] {
            self.secondary_accent = current.secondary_accent;
        }
        if self.bg_tint == [4, 4, 5, 255] {
            self.bg_tint = current.bg_tint;
        }
        if self.card_tint == [16, 16, 18, 235] {
            self.card_tint = current.card_tint;
        }
    }

    pub fn preset_midnight_frost() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Midnight Frost".to_string();
        s.dynamic_album_accent = true;
        s.accent_color = [130, 178, 255, 255];
        s.secondary_accent = [165, 130, 255, 255];
        s.bg_tint = [9, 12, 20, 220];
        s.card_tint = [20, 25, 38, 148];
        s.blur_strength = 0.92;
        s.panel_opacity = 0.54;
        s.border_opacity = 0.15;
        s.glow_intensity = 0.72;
        s.font_preset = FontPreset::Onest;
        s.wave_style = WaveStyle::MirroredBars;
        s.dock_position = DockPos::IconsOnlyLeft;
        s
    }

    pub fn preset_carbon_matte() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Carbon Matte".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [255, 255, 255, 255];
        s.secondary_accent = [255, 85, 0, 255];
        s.bg_tint = [12, 12, 14, 248];
        s.card_tint = [24, 24, 28, 224];
        s.blur_strength = 0.35;
        s.panel_opacity = 0.88;
        s.border_opacity = 0.14;
        s.glow_intensity = 0.18;
        s.dwm_backdrop = DwmBackdrop::Solid;
        s.card_rounding = 8.0;
        s.button_rounding = 6.0;
        s.player_style = PlayerStyle::FullBottomBar;
        s
    }

    pub fn preset_solar_ember() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Solar Ember".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [255, 85, 0, 255];
        s.secondary_accent = [255, 160, 72, 255];
        s.bg_tint = [14, 10, 9, 236];
        s.card_tint = [28, 21, 19, 175];
        s.blur_strength = 0.78;
        s.panel_opacity = 0.68;
        s.glow_intensity = 0.65;
        s.wave_style = WaveStyle::ClassicBars;
        s.card_rounding = 16.0;
        s.player_style = PlayerStyle::FloatingIsland;
        s
    }

    pub fn preset_stealth_minimal() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Stealth Minimal".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [235, 235, 240, 255];
        s.secondary_accent = [140, 142, 152, 255];
        s.bg_tint = [6, 6, 7, 252];
        s.card_tint = [16, 16, 18, 220];
        s.blur_strength = 0.20;
        s.panel_opacity = 0.92;
        s.border_opacity = 0.08;
        s.glow_intensity = 0.05;
        s.frost_grain = 0.0;
        s.dwm_backdrop = DwmBackdrop::Solid;
        s.card_rounding = 6.0;
        s.card_density = CardDensity::CompactRows;
        s.dock_position = DockPos::IconsOnlyLeft;
        s.compact_player = true;
        s
    }

    pub fn preset_liquid_quartz() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Liquid Quartz".to_string();
        s.dynamic_album_accent = true;
        s.accent_color = [255, 255, 255, 255];
        s.secondary_accent = [200, 210, 230, 255];
        s.bg_tint = [16, 17, 22, 180];
        s.card_tint = [34, 36, 44, 128];
        s.blur_strength = 0.96;
        s.panel_opacity = 0.44;
        s.border_opacity = 0.24;
        s.frost_grain = 0.28;
        s.glow_intensity = 0.78;
        s.dwm_backdrop = DwmBackdrop::Acrylic;
        s.card_rounding = 20.0;
        s.button_rounding = 16.0;
        s.font_preset = FontPreset::Manrope;
        s.wave_style = WaveStyle::LiveFftSpectrum;
        s
    }

    pub fn preset_studio_orange_glass() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "SoundCloud Glass".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [255, 85, 0, 255];
        s.secondary_accent = [255, 255, 255, 255];
        s.bg_tint = [15, 15, 16, 222];
        s.card_tint = [28, 28, 31, 168];
        s.blur_strength = 0.72;
        s.panel_opacity = 0.66;
        s.border_opacity = 0.14;
        s.glow_intensity = 0.46;
        s.dwm_backdrop = DwmBackdrop::Mica;
        s.card_rounding = 14.0;
        s.card_density = CardDensity::WideWave;
        s.dock_position = DockPos::Top;
        s.player_style = PlayerStyle::FloatingIsland;
        s
    }

    pub fn preset_cyber_slate() -> Self {
        let mut s = Self::preset_obsidian_arc();
        s.preset_name = "Cyber Slate".to_string();
        s.dynamic_album_accent = false;
        s.accent_color = [255, 102, 0, 255];
        s.secondary_accent = [220, 224, 232, 255];
        s.bg_tint = [13, 15, 19, 236];
        s.card_tint = [23, 26, 33, 185];
        s.blur_strength = 0.60;
        s.panel_opacity = 0.74;
        s.border_opacity = 0.18;
        s.glow_intensity = 0.40;
        s.font_preset = FontPreset::Onest;
        s.wave_style = WaveStyle::NeonCurve;
        s.dock_position = DockPos::Right;
        s.player_style = PlayerStyle::CornerCapsule;
        s
    }

    /// Strictly 2 canonical variants (`Dark` & `Light`); Legacy is `UiMode::SoundCloudClassic`.
    pub fn all_builtin_presets() -> Vec<Self> {
        vec![Self::preset_new_dark(), Self::preset_new_light()]
    }

    /// Returns a sanitized copy suitable for export or server upload (never includes local paths).
    pub fn to_portable(&self) -> Self {
        let mut portable = self.clone();
        portable.schema_version = 2;
        portable.custom_wallpaper = None;
        portable.custom_font_path = None;
        portable.wallpaper.local_path = None;
        portable.sanitize();
        portable
    }

    /// Returns a sanitized JSON string suitable for server upload (never includes local paths).
    pub fn to_portable_json(&self) -> Result<String> {
        let portable = self.to_portable();
        serde_json::to_string(&portable).context(crate::i18n::loc(
            "Failed to serialize theme",
            "Не удалось сериализовать тему",
        ))
    }

    pub fn export_share_code(&self) -> Result<String> {
        let portable = self.to_portable();
        let json = serde_json::to_vec(&portable)?;
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&json)?;
        let compressed = enc.finish()?;
        Ok(format!("NMBT1:{}", URL_SAFE_NO_PAD.encode(compressed)))
    }

    pub fn import_share_code(raw: &str) -> Result<Self> {
        const MAX_THEME_BYTES: usize = 256 * 1024;
        let trimmed = raw.trim();
        anyhow::ensure!(
            trimmed.len() <= MAX_THEME_BYTES * 2,
            "{}",
            crate::i18n::loc("Theme code is too large", "Код темы слишком большой")
        );
        let b64_opt = trimmed
            .strip_prefix("NMBT1:")
            .or_else(|| trimmed.strip_prefix("RC1:"));
        let mut cfg: Self = if let Some(b64) = b64_opt {
            let b64_clean = b64.trim();
            anyhow::ensure!(
                b64_clean.len() <= MAX_THEME_BYTES,
                "{}",
                crate::i18n::loc(
                    "Theme code exceeds maximum size",
                    "Код темы превышает допустимый размер",
                )
            );
            let compressed = URL_SAFE_NO_PAD
                .decode(b64_clean)
                .context(crate::i18n::loc(
                    "Invalid theme code format",
                    "Некорректный формат кода темы",
                ))?;
            let dec = ZlibDecoder::new(&compressed[..]);
            let mut json = Vec::new();
            dec.take((MAX_THEME_BYTES + 1) as u64)
                .read_to_end(&mut json)
                .context(crate::i18n::loc(
                    "Failed to unpack theme code",
                    "Не удалось распаковать код темы",
                ))?;
            anyhow::ensure!(
                json.len() <= MAX_THEME_BYTES,
                "{}",
                crate::i18n::loc(
                    "Unpacked theme exceeds maximum size",
                    "Распакованная тема превышает допустимый размер",
                )
            );
            serde_json::from_slice(&json).context(crate::i18n::loc(
                "Corrupted theme structure",
                "Повреждённая структура темы",
            ))?
        } else {
            anyhow::ensure!(
                trimmed.len() <= MAX_THEME_BYTES,
                "{}",
                crate::i18n::loc(
                    "Theme JSON exceeds maximum size",
                    "JSON темы превышает допустимый размер",
                )
            );
            serde_json::from_str(trimmed).map_err(|e| {
                anyhow!(
                    "{} ({e})",
                    crate::i18n::loc(
                        "Expected THM-..., NMBT1:... code or theme JSON",
                        "Ожидался код THM-..., NMBT1:... или JSON темы",
                    )
                )
            })?
        };
        // Strip external filesystem / UNC / URL paths from untrusted imported themes.
        cfg.custom_wallpaper = None;
        cfg.custom_font_path = None;
        cfg.wallpaper.local_path = None;
        cfg.sanitize();
        Ok(cfg)
    }

    pub fn sanitize(&mut self) {
        let finite_or = |v: f32, def: f32, lo: f32, hi: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        if self.preset_name == "New Dark" {
            self.preset_name = "Dark".to_string();
        } else if self.preset_name == "New Light" {
            self.preset_name = "Light".to_string();
        }
        if !self.use_custom_colors {
            if self.preset_name == "Light" {
                self.is_light_base = true;
            } else if self.preset_name == "Dark" {
                self.is_light_base = false;
            }
        }
        self.blur_strength = finite_or(self.blur_strength, 0.72, 0.0, 1.0);
        self.panel_opacity = finite_or(self.panel_opacity, 0.72, 0.05, 1.0);
        self.border_opacity = finite_or(self.border_opacity, 0.18, 0.0, 0.6);
        self.frost_grain = finite_or(self.frost_grain, 0.06, 0.0, 0.5);
        self.glow_intensity = finite_or(self.glow_intensity, 0.45, 0.0, 1.0);
        self.card_rounding = finite_or(self.card_rounding, 14.0, 0.0, 28.0);
        self.button_rounding = finite_or(self.button_rounding, 10.0, 0.0, 24.0);
        self.panel_gap = finite_or(self.panel_gap, 14.0, 4.0, 26.0);
        self.animation_speed = finite_or(self.animation_speed, 1.0, 0.3, 2.5);
        self.font_scale = finite_or(self.font_scale, 1.0, 0.88, 1.22);
        self.sidebar_width = finite_or(self.sidebar_width, 210.0, 150.0, 340.0);
        self.sidebar_inset = finite_or(self.sidebar_inset, 12.0, 0.0, 32.0);
        self.sidebar_row_height = finite_or(self.sidebar_row_height, 36.0, 26.0, 56.0);
        self.wallpaper.sanitize();
        if self.preset_name.chars().count() > 64 {
            self.preset_name = self.preset_name.chars().take(64).collect();
        }
        self.shared_key = self
            .shared_key
            .as_deref()
            .and_then(normalize_theme_key);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiThemeState {
    pub mode: UiMode,
    pub classic_variant: ClassicVariant,
    pub studio: CustomStudioConfig,
    pub saved_presets: Vec<CustomStudioConfig>,
}

impl Default for UiThemeState {
    fn default() -> Self {
        Self {
            mode: UiMode::SoundCloudClassic,
            classic_variant: ClassicVariant::Dark,
            studio: CustomStudioConfig::preset_obsidian_arc(),
            saved_presets: CustomStudioConfig::all_builtin_presets(),
        }
    }
}

/// Сетка 4×4 усреднённых цветов обложки для плавного фонового градиента
/// в духе Apple Music: каждый угол, засвет и тень остаются на своих реальных местах.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverGrid {
    pub cells: [[u8; 3]; 16],
}

impl CoverGrid {
    pub fn solid(rgb: [u8; 3]) -> Self {
        Self { cells: [rgb; 16] }
    }

    pub fn neutral(luma: u8) -> Self {
        Self::solid([luma, luma, luma])
    }

    /// Проверяет, что все 16 ячеек практически ахроматические (Ч/Б / белая / серая обложка).
    pub fn is_monochrome(&self) -> bool {
        self.cells.iter().all(|c| {
            c[0].max(c[1]).max(c[2])
                .saturating_sub(c[0].min(c[1]).min(c[2]))
                <= 6
        })
    }

    /// Возвращает копию сетки в оттенках серого (сохраняя реальную композицию света и теней Ч/Б обложки).
    pub fn to_grayscale(self) -> Self {
        let mut cells = [[0u8; 3]; 16];
        for (i, c) in self.cells.iter().enumerate() {
            let y = (0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32)
                .round()
                .clamp(0.0, 255.0) as u8;
            cells[i] = [y, y, y];
        }
        Self { cells }
    }
}

/// Строит сетку 4×4 (16 ячеек row-major) из произвольного RGBA-буфера миниатюры обложки.
pub fn extract_cover_grid(rgba: &[u8], width: u32, height: u32) -> Option<CoverGrid> {
    let w = width as usize;
    let h = height as usize;
    let needed = w.checked_mul(h).and_then(|n| n.checked_mul(4))?;
    if w == 0 || h == 0 || rgba.len() < needed {
        return None;
    }
    let mut cells = [[24u8, 24u8, 28u8]; 16];
    for gy in 0..4usize {
        let y0 = gy * h / 4;
        let y1 = ((gy + 1) * h / 4).max(y0 + 1).min(h);
        for gx in 0..4usize {
            let x0 = gx * w / 4;
            let x1 = ((gx + 1) * w / 4).max(x0 + 1).min(w);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut cnt = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let off = (y * w + x) * 4;
                    let a = rgba[off + 3] as u64;
                    if a < 16 {
                        continue;
                    }
                    sr += rgba[off] as u64 * a;
                    sg += rgba[off + 1] as u64 * a;
                    sb += rgba[off + 2] as u64 * a;
                    cnt += a;
                }
            }
            if let Some(q) = sr.checked_div(cnt) {
                cells[gy * 4 + gx] = [
                    q.min(255) as u8,
                    (sg / cnt).min(255) as u8,
                    (sb / cnt).min(255) as u8,
                ];
            }
        }
    }
    Some(CoverGrid { cells })
}

/// Трёхцветная палитра обложки трека (основной + вторичный + третий/подсветка)
/// для плавных градиентов фона и лава-лампы. Для настоящих Ч/Б обложек все три цвета
/// строго нейтральные (`R == G == B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverPalette {
    pub primary: [u8; 3],
    pub secondary: [u8; 3],
    pub tertiary: [u8; 3],
}

impl CoverPalette {
    #[inline]
    pub fn neutral_dark() -> Self {
        Self {
            primary: [96, 96, 96],
            secondary: [84, 84, 84],
            tertiary: [112, 112, 112],
        }
    }

    #[inline]
    pub fn neutral_light() -> Self {
        Self {
            primary: [128, 128, 128],
            secondary: [118, 118, 118],
            tertiary: [142, 142, 142],
        }
    }

    #[inline]
    pub fn neutral_for(cls: CoverColorClass) -> Self {
        match cls {
            CoverColorClass::MonochromeLight => Self::neutral_light(),
            CoverColorClass::MonochromeDark => Self::neutral_dark(),
            CoverColorClass::Chromatic(rgb) => derive_analogous_palette(rgb),
        }
    }

    /// Проверяет, что палитра содержит более одного заметно отличающегося оттенка.
    #[inline]
    pub fn is_neutral(&self) -> bool {
        let is_gray = |c: [u8; 3]| c[0].max(c[1]).max(c[2]).saturating_sub(c[0].min(c[1]).min(c[2])) <= 2;
        is_gray(self.primary) && is_gray(self.secondary) && is_gray(self.tertiary)
    }

    #[inline]
    pub fn backdrop_colors(self, is_light_theme: bool) -> [[u8; 3]; 3] {
        if self.is_neutral() {
            let v = if is_light_theme { [144, 144, 144] } else { [104, 104, 104] };
            [v, v, v]
        } else {
            [self.primary, self.secondary, self.tertiary]
        }
    }
}

/// Классификация цветовой палитры загруженной обложки трека.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverColorClass {
    /// Выраженная цветная обложка с достаточной долей насыщенных пикселей.
    Chromatic([u8; 3]),
    /// Светлая / белая / серебристая ахроматическая обложка.
    MonochromeLight,
    /// Тёмная / чёрная / серая Ч/Б обложка.
    MonochromeDark,
}

impl CoverColorClass {
    #[inline]
    pub fn is_monochrome(self) -> bool {
        matches!(self, Self::MonochromeLight | Self::MonochromeDark)
    }

    #[inline]
    pub fn chromatic_accent(self) -> Option<[u8; 4]> {
        match self {
            Self::Chromatic([r, g, b]) => Some([r, g, b, 255]),
            Self::MonochromeLight | Self::MonochromeDark => None,
        }
    }

    /// Акцент для основного фона окна: нейтральный серый (`R == G == B`) для Ч/Б и белых обложек.
    #[inline]
    pub fn backdrop_accent(self, is_light_theme: bool) -> [u8; 4] {
        match self {
            Self::Chromatic([r, g, b]) => [r, g, b, 255],
            Self::MonochromeLight => {
                if is_light_theme {
                    [156, 156, 156, 255]
                } else {
                    [128, 128, 128, 255]
                }
            }
            Self::MonochromeDark => {
                if is_light_theme {
                    [124, 124, 124, 255]
                } else {
                    [96, 96, 96, 255]
                }
            }
        }
    }
}

fn rgb_to_hsl_f32(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let delta = max_c - min_c;
    let l = 0.5 * (max_c + min_c);
    if delta <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        delta / (2.0 - max_c - min_c).max(1e-5)
    } else {
        delta / (max_c + min_c).max(1e-5)
    };
    let h = if (max_c - r).abs() < 1e-5 {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if (max_c - g).abs() < 1e-5 {
        (((b - r) / delta) + 2.0) / 6.0
    } else {
        (((r - g) / delta) + 4.0) / 6.0
    };
    (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb_u8(h: f32, s: f32, l: f32) -> [u8; 3] {
    let h = h.rem_euclid(1.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h * 6.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let m = l - c * 0.5;
    let (r, g, b) = if hp < 1.0 {
        (c, x, 0.0)
    } else if hp < 2.0 {
        (x, c, 0.0)
    } else if hp < 3.0 {
        (0.0, c, x)
    } else if hp < 4.0 {
        (0.0, x, c)
    } else if hp < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn lift_cover_rgb(mut r: f32, mut g: f32, mut b: f32, target_lum: f32, max_boost: f32) -> [u8; 3] {
    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
    if lum < target_lum {
        let boost = ((target_lum + 8.0) / lum.max(24.0)).min(max_boost);
        r = (r * boost).min(255.0);
        g = (g * boost).min(255.0);
        b = (b * boost).min(255.0);
    }
    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
    ]
}

/// Строит мягкую 3-цветную аналогичную палитру из одного оттенка (для однотонных
/// и атмосферных обложек, чтобы градиент фона оставался живым и объёмным).
pub fn derive_analogous_palette(primary: [u8; 3]) -> CoverPalette {
    let (h, s, l) = rgb_to_hsl_f32(primary);
    if s < 0.06 {
        return if l >= 0.56 {
            CoverPalette::neutral_light()
        } else {
            CoverPalette::neutral_dark()
        };
    }
    // Для приглушённых атмосферных обложек (как холодный серо-бирюзовый) делаем сдвиг чуть шире
    // и держим насыщенность благородной, чтобы получалась кинематографичная глубина.
    let spread = if s < 0.30 { 0.065 } else { 0.052 };
    let sec_s = (s * 0.92).clamp(0.12, 0.72);
    let ter_s = (s * 0.86).clamp(0.10, 0.68);
    let secondary = hsl_to_rgb_u8(h - spread, sec_s, (l * 0.90).clamp(0.28, 0.58));
    let tertiary = hsl_to_rgb_u8(h + spread * 1.15, ter_s, (l * 1.06).clamp(0.36, 0.66));
    CoverPalette {
        primary,
        secondary,
        tertiary,
    }
}

/// Классифицирует обложку и одновременно извлекает до 3 заметно разных цветов для
/// плавного градиента фона и лава-лампы.
/// - Устойчив к маленькому яркому пятну на Ч/Б или белой обложке (оставляет их нейтральными).
/// - Распознаёт атмосферные низконасыщенные обложки (холодный серо-синий, приглушённый бирюзовый,
///   тёмно-болотный туман), которые старый алгоритм сбрасывал в мёртвый серый.
pub fn analyze_cover_colors(rgba: &[u8]) -> Option<(CoverColorClass, CoverPalette)> {
    if rgba.len() < 16 {
        return None;
    }
    let mut buckets = [(0u64, 0u64, 0u64, 0u64); 12];
    let mut bucket_counts = [0usize; 12];
    // Второй проход в том же цикле: все пиксели с ощутимым оттенком (RGB spread >= 8/255),
    // включая тёмные атмосферные тени, которые раньше отбрасывались порогом max_c > 0.15.
    let mut atm_buckets = [(0u64, 0u64, 0u64, 0u64); 12];
    let mut atm_counts = [0usize; 12];

    let step = (rgba.len() / 4 / 1024).max(1) * 4;
    let mut total_sampled: usize = 0;
    let mut chromatic_count: usize = 0;
    let mut vivid_count: usize = 0;
    let mut atm_count: usize = 0;
    let mut lum_sum: f32 = 0.0;

    let mut i = 0;
    while i + 3 < rgba.len() {
        if rgba[i + 3] < 16 {
            i += step;
            continue;
        }
        total_sampled += 1;
        let r = rgba[i] as f32 / 255.0;
        let g = rgba[i + 1] as f32 / 255.0;
        let b = rgba[i + 2] as f32 / 255.0;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let delta = max_c - min_c;
        let sat = if max_c > 0.01 { delta / max_c } else { 0.0 };
        lum_sum += 0.299 * r + 0.587 * g + 0.114 * b;

        let compute_hue = || {
            if delta < 0.0001 {
                0.0
            } else if (max_c - r).abs() < 0.001 {
                60.0 * (((g - b) / delta).rem_euclid(6.0))
            } else if (max_c - g).abs() < 0.001 {
                60.0 * (((b - r) / delta) + 2.0)
            } else {
                60.0 * (((r - g) / delta) + 4.0)
            }
        };

        if sat > 0.35 && max_c > 0.18 && max_c < 0.96 {
            vivid_count += 1;
        }
        if sat > 0.22 && max_c > 0.15 && max_c < 0.97 {
            chromatic_count += 1;
            let idx = ((compute_hue() / 30.0).floor() as usize).min(11);
            // Честный вес по площади: НЕ возводим sat в квадрат, чтобы маленький яркий ковёр
            // или логотип не перебивали 75% основного тёплого/бежевого/синего фона обложки.
            let w = ((sat * 0.65 + 0.35) * (0.45 + max_c * 0.55) * 100.0) as u64 + 1;
            buckets[idx].0 += w;
            buckets[idx].1 += (rgba[i] as u64) * w;
            buckets[idx].2 += (rgba[i + 1] as u64) * w;
            buckets[idx].3 += (rgba[i + 2] as u64) * w;
            bucket_counts[idx] += 1;
        }
        // Атмосферный проход: отлавливает тонкие оттенки теней/стен (delta >= ~8/255),
        // при этом полностью игнорирует чисто-серый шум (delta <= 2..7/255).
        if delta >= 0.028 && (0.07..=0.96).contains(&max_c) {
            atm_count += 1;
            let idx = ((compute_hue() / 30.0).floor() as usize).min(11);
            let w = ((delta * (0.35 + max_c)) * 220.0) as u64 + 1;
            atm_buckets[idx].0 += w;
            atm_buckets[idx].1 += (rgba[i] as u64) * w;
            atm_buckets[idx].2 += (rgba[i + 1] as u64) * w;
            atm_buckets[idx].3 += (rgba[i + 2] as u64) * w;
            atm_counts[idx] += 1;
        }
        i += step;
    }

    if total_sampled == 0 {
        return None;
    }
    let mean_lum = lum_sum / total_sampled as f32;
    let mono = if mean_lum >= 0.56 {
        CoverColorClass::MonochromeLight
    } else {
        CoverColorClass::MonochromeDark
    };

    let bucket_dist = |a: usize, b: usize| -> usize {
        let d = a.abs_diff(b);
        d.min(12 - d)
    };
    let build_multi_palette = |primary_idx: usize,
                               primary_rgb: [u8; 3],
                               src_b: &[(u64, u64, u64, u64); 12],
                               src_c: &[usize; 12],
                               primary_w: u64,
                               min_ratio: f32,
                               target_lum: f32,
                               max_boost: f32|
     -> CoverPalette {
        let min_count = (total_sampled as f32 * min_ratio).ceil() as usize;
        let min_w = (primary_w as f32 * 0.16) as u64;
        let mut sec_pick: Option<(usize, [u8; 3])> = None;
        let mut best_sec_w = 0u64;
        for idx in 0..12 {
            if bucket_dist(idx, primary_idx) < 2 {
                continue;
            }
            if src_c[idx] < min_count.max(3) || src_b[idx].0 < min_w {
                continue;
            }
            if src_b[idx].0 > best_sec_w {
                let bw = src_b[idx].0 as f32;
                let rgb = lift_cover_rgb(
                    src_b[idx].1 as f32 / bw,
                    src_b[idx].2 as f32 / bw,
                    src_b[idx].3 as f32 / bw,
                    target_lum,
                    max_boost,
                );
                let (_, hs, _) = rgb_to_hsl_f32(rgb);
                if hs >= 0.10 {
                    best_sec_w = src_b[idx].0;
                    sec_pick = Some((idx, rgb));
                }
            }
        }
        let Some((sec_idx, secondary)) = sec_pick else {
            return derive_analogous_palette(primary_rgb);
        };
        let mut ter_pick: Option<[u8; 3]> = None;
        let mut best_ter_w = 0u64;
        for idx in 0..12 {
            if bucket_dist(idx, primary_idx) < 2 || bucket_dist(idx, sec_idx) < 2 {
                continue;
            }
            if src_c[idx] < min_count.max(3) || src_b[idx].0 < (primary_w as f32 * 0.12) as u64 {
                continue;
            }
            if src_b[idx].0 > best_ter_w {
                let bw = src_b[idx].0 as f32;
                let rgb = lift_cover_rgb(
                    src_b[idx].1 as f32 / bw,
                    src_b[idx].2 as f32 / bw,
                    src_b[idx].3 as f32 / bw,
                    target_lum + 8.0,
                    max_boost,
                );
                let (_, hs, _) = rgb_to_hsl_f32(rgb);
                if hs >= 0.10 {
                    best_ter_w = src_b[idx].0;
                    ter_pick = Some(rgb);
                }
            }
        }
        let tertiary = ter_pick.unwrap_or_else(|| {
            // 2-цветная обложка: мягкий световой мост между primary и secondary
            let (h1, s1, l1) = rgb_to_hsl_f32(primary_rgb);
            let (h2, s2, l2) = rgb_to_hsl_f32(secondary);
            let mut dh = h2 - h1;
            if dh > 0.5 {
                dh -= 1.0;
            } else if dh < -0.5 {
                dh += 1.0;
            }
            hsl_to_rgb_u8(
                h1 + dh * 0.5,
                ((s1 + s2) * 0.48).clamp(0.14, 0.72),
                ((l1 + l2) * 0.5 + 0.06).clamp(0.38, 0.68),
            )
        });
        CoverPalette {
            primary: primary_rgb,
            secondary,
            tertiary,
        }
    };

    let chromatic_ratio = chromatic_count as f32 / total_sampled as f32;
    let vivid_ratio = vivid_count as f32 / total_sampled as f32;

    // Проход 1: классические цветные обложки.
    if chromatic_ratio >= 0.13
        && (vivid_ratio >= 0.04 || chromatic_ratio >= 0.24)
        && let Some((best_idx, best)) = buckets.iter().enumerate().max_by_key(|(_, b)| b.0)
        && best.0 > 0
        && (bucket_counts[best_idx] as f32 / total_sampled as f32) >= 0.06
    {
        let bw = best.0 as f32;
        let raw_rgb = [
            (best.1 as f32 / bw).round().clamp(0.0, 255.0) as u8,
            (best.2 as f32 / bw).round().clamp(0.0, 255.0) as u8,
            (best.3 as f32 / bw).round().clamp(0.0, 255.0) as u8,
        ];
        let (_, hsl_s, _) = rgb_to_hsl_f32(raw_rgb);
        if hsl_s >= 0.22 {
            let primary = lift_cover_rgb(
                raw_rgb[0] as f32,
                raw_rgb[1] as f32,
                raw_rgb[2] as f32,
                112.0,
                2.05,
            );
            let pal = build_multi_palette(
                best_idx,
                primary,
                &buckets,
                &bucket_counts,
                best.0,
                0.035,
                108.0,
                2.05,
            );
            return Some((CoverColorClass::Chromatic(primary), pal));
        }
    }

    // Проход 2: атмосферные / кинематографичные низконасыщенные обложки (например, холодный
    // серо-бирюзовый / сине-сланцевый полумрак), где цвет покрывает значительную часть кадра.
    let atm_ratio = atm_count as f32 / total_sampled as f32;
    if atm_ratio >= 0.28 {
        // Ищем сильнейший соседний кластер (±1 бакет, чтобы пограничный сине-голубой/бирюзовый не дробился).
        let mut best_cluster_idx = 0usize;
        let mut best_cluster_count = 0usize;
        let mut best_cluster_w = 0u64;
        for idx in 0..12 {
            let prev = (idx + 11) % 12;
            let next = (idx + 1) % 12;
            let c_sum = atm_counts[prev] + atm_counts[idx] + atm_counts[next];
            let w_sum = atm_buckets[prev].0 + atm_buckets[idx].0 + atm_buckets[next].0;
            if c_sum > best_cluster_count || (c_sum == best_cluster_count && w_sum > best_cluster_w)
            {
                best_cluster_count = c_sum;
                best_cluster_w = w_sum;
                best_cluster_idx = idx;
            }
        }
        let cluster_ratio = best_cluster_count as f32 / total_sampled as f32;
        if cluster_ratio >= 0.22 && best_cluster_w > 0 {
            let prev = (best_cluster_idx + 11) % 12;
            let next = (best_cluster_idx + 1) % 12;
            let mut sum_w = 0u64;
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            for k in [prev, best_cluster_idx, next] {
                sum_w += atm_buckets[k].0;
                sum_r += atm_buckets[k].1;
                sum_g += atm_buckets[k].2;
                sum_b += atm_buckets[k].3;
            }
            if sum_w > 0 {
                let sw = sum_w as f32;
                let avg_r = sum_r as f32 / sw;
                let avg_g = sum_g as f32 / sw;
                let avg_b = sum_b as f32 / sw;
                let avg_rgb = [
                    avg_r.round().clamp(0.0, 255.0) as u8,
                    avg_g.round().clamp(0.0, 255.0) as u8,
                    avg_b.round().clamp(0.0, 255.0) as u8,
                ];
                let (h, s, _) = rgb_to_hsl_f32(avg_rgb);
                if s >= 0.08 {
                    // Мягко раскрываем оттенок до благородного сланцево-дымчатого тона (не неон и не серый).
                    let refined_s = (s * 1.45).clamp(0.18, 0.42);
                    let refined_l = 0.44;
                    let primary = hsl_to_rgb_u8(h, refined_s, refined_l);
                    let pal = build_multi_palette(
                        best_cluster_idx,
                        primary,
                        &atm_buckets,
                        &atm_counts,
                        atm_buckets[best_cluster_idx].0.max(1),
                        0.06,
                        106.0,
                        2.0,
                    );
                    return Some((CoverColorClass::Chromatic(primary), pal));
                }
            }
        }
    }

    let neutral_pal = CoverPalette::neutral_for(mono);
    Some((mono, neutral_pal))
}

/// Классифицирует загруженную обложку трека по **доле насыщенных пикселей** (устойчиво к
/// одному маленькому яркому пятну вроде красного каблука, логотипа или оттенка кожи).
pub fn classify_cover_colors(rgba: &[u8]) -> Option<CoverColorClass> {
    analyze_cover_colors(rgba).map(|(cls, _)| cls)
}

/// Извлекает сочный доминантный цвет из обложки трека (для Hero-баннера SoundCloud и Dynamic Accent).
/// Возвращает `None` для белых, чёрных, серых и преимущественно ахроматических обложек.
pub fn extract_dominant_accent(rgba: &[u8]) -> Option<[u8; 4]> {
    classify_cover_colors(rgba)?.chromatic_accent()
}

/// Подмешивает тон `accent` в чистый нейтральный графит/жемчуг (`R == G == B`).
/// - Для `MonochromeLight` / `MonochromeDark` (когда `animated_accent` сошёлся к серому,
///   `spread <= 2`) или строго серого `accent` (`spread == 0`) тинт равен строго `0%`.
/// - Во время плавного перехода между цветной и Ч/Б обложкой сила тинта пропорционально
///   затухает по `spread`, поэтому поверхности перекрашиваются без скачков вместе с `animated_accent`.
#[inline]
pub fn adaptive_tint_rgb(
    base_gray: u8,
    accent: [u8; 3],
    strength: f32,
    cover_class: Option<CoverColorClass>,
) -> [u8; 3] {
    let max_c = accent[0].max(accent[1]).max(accent[2]);
    let min_c = accent[0].min(accent[1]).min(accent[2]);
    let spread = max_c.saturating_sub(min_c);
    if spread == 0 || (cover_class.is_some_and(CoverColorClass::is_monochrome) && spread <= 2) {
        return [base_gray, base_gray, base_gray];
    }
    let chroma_weight = (spread as f32 / 24.0).clamp(0.0, 1.0);
    let t = (strength * chroma_weight).clamp(0.0, 1.0);
    let b = base_gray as f32;
    [
        (b + (accent[0] as f32 - b) * t)
            .round()
            .clamp(0.0, 255.0) as u8,
        (b + (accent[1] as f32 - b) * t)
            .round()
            .clamp(0.0, 255.0) as u8,
        (b + (accent[2] as f32 - b) * t)
            .round()
            .clamp(0.0, 255.0) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_rgba(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        for _ in 0..(w * h) {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    }

    #[test]
    fn extract_dominant_accent_rejects_white_with_beige_spot_and_bw() {
        // Pure white 48x48 cover with a ~4.5% beige/skin spot (like ihatelove / Abu Dhaby Ba6y).
        let mut white_beige = make_solid_rgba(48, 48, [248, 248, 248]);
        for y in 0..10 {
            for x in 0..10 {
                let off = (y * 48 + x) * 4;
                white_beige[off..off + 4].copy_from_slice(&[202, 161, 139, 255]);
            }
        }
        assert_eq!(extract_dominant_accent(&white_beige), None);

        // Dark B&W cover with a ~6% muted warm/flesh spot (like OG Buda).
        let mut bw_spot = make_solid_rgba(48, 48, [26, 26, 28]);
        for y in 0..12 {
            for x in 0..12 {
                let off = (y * 48 + x) * 4;
                bw_spot[off..off + 4].copy_from_slice(&[157, 106, 93, 255]);
            }
        }
        assert_eq!(extract_dominant_accent(&bw_spot), None);

        // Pure neutral grey cover.
        let grey = make_solid_rgba(48, 48, [128, 128, 130]);
        assert_eq!(extract_dominant_accent(&grey), None);

        // Vivid blue cover must still return a strong blue accent.
        let blue = make_solid_rgba(48, 48, [30, 104, 230]);
        let acc = extract_dominant_accent(&blue).expect("vivid blue cover should extract accent");
        assert!(acc[2] > acc[0] + 60, "expected blue-dominant accent, got {acc:?}");
    }

    #[test]
    fn analyze_cover_colors_detects_atmospheric_slate_teal_and_multicolor_palette() {
        // Atmospheric dark slate-teal cover (like moody cinema photography: low sat, dark walls)
        // must NOT be crushed to dead grey.
        let slate = make_solid_rgba(48, 48, [32, 48, 56]);
        let (cls, pal) = analyze_cover_colors(&slate).expect("slate-teal should analyze");
        match cls {
            CoverColorClass::Chromatic([r, g, b]) => {
                assert!(b > r && g > r, "expected cool slate-teal hue, got ({r},{g},{b})");
            }
            other => panic!("expected Chromatic slate-teal, got {other:?}"),
        }
        assert!(!pal.is_neutral(), "atmospheric palette should keep cool hue");

        // Multi-color cover (gold + deep green + crimson, like Gucci-style artwork)
        // must produce distinct primary/secondary/tertiary hues instead of one flat color.
        let mut multi = make_solid_rgba(48, 48, [36, 40, 38]);
        for y in 0..48 {
            for x in 0..48 {
                let off = (y * 48 + x) * 4;
                if y < 22 && x < 24 {
                    multi[off..off + 4].copy_from_slice(&[204, 168, 58, 255]); // gold
                } else if y < 22 {
                    multi[off..off + 4].copy_from_slice(&[178, 38, 46, 255]); // crimson
                } else if x < 24 {
                    multi[off..off + 4].copy_from_slice(&[34, 128, 72, 255]); // emerald
                }
            }
        }
        let (_, mp) = analyze_cover_colors(&multi).expect("multicolor should analyze");
        assert!(!mp.is_neutral());
        let (h1, _, _) = rgb_to_hsl_f32(mp.primary);
        let (h2, _, _) = rgb_to_hsl_f32(mp.secondary);
        let (h3, _, _) = rgb_to_hsl_f32(mp.tertiary);
        let hdist = |a: f32, b: f32| {
            let d = (a - b).abs();
            d.min(1.0 - d)
        };
        assert!(hdist(h1, h2) > 0.12, "primary {h1:.2} and secondary {h2:.2} should be distinct");
        assert!(hdist(h1, h3) > 0.12 && hdist(h2, h3) > 0.12, "tertiary {h3:.2} should be distinct");
    }

    #[test]
    fn dominant_color_favors_large_beige_wall_over_small_bright_red_carpet() {
        // 75% warm muted beige wallpaper, 15% dark shadow, 10% vivid red carpet (like "Я больше не сплю").
        let mut img = make_solid_rgba(48, 48, [196, 174, 146]);
        for y in 36..48 {
            for x in 0..32 {
                let off = (y * 48 + x) * 4;
                img[off..off + 4].copy_from_slice(&[24, 18, 16, 255]);
            }
        }
        for y in 32..48 {
            for x in 32..46 {
                let off = (y * 48 + x) * 4;
                img[off..off + 4].copy_from_slice(&[192, 24, 28, 255]);
            }
        }
        let (cls, _) = analyze_cover_colors(&img).expect("should analyze");
        match cls {
            CoverColorClass::Chromatic([r, g, b]) => {
                // Warm beige has noticeable green channel (g >= b and g > r * 0.65), unlike brick-red!
                assert!(g as f32 > r as f32 * 0.65 && g > b, "expected warm beige dominance, got ({r},{g},{b})");
            }
            other => panic!("expected Chromatic warm beige, got {other:?}"),
        }
        let grid = extract_cover_grid(&img, 48, 48).expect("grid");
        // Top-right cell must be warm beige; bottom-right cell must carry the red carpet hint.
        let tr = grid.cells[3];
        let br = grid.cells[15];
        assert!(tr[1] > 140 && tr[0] > 160, "top-right should be beige, got {tr:?}");
        assert!(br[0] > br[1] + 50, "bottom-right should reflect red carpet, got {br:?}");
    }

    #[test]
    fn adaptive_tint_rgb_is_neutral_on_mono_and_smooth_during_transition() {
        // Strictly neutral on settled monochrome covers.
        assert_eq!(
            adaptive_tint_rgb(26, [96, 96, 96], 0.12, Some(CoverColorClass::MonochromeDark)),
            [26, 26, 26]
        );
        assert_eq!(
            adaptive_tint_rgb(250, [128, 128, 128], 0.10, Some(CoverColorClass::MonochromeLight)),
            [250, 250, 250]
        );
        assert_eq!(
            adaptive_tint_rgb(26, [98, 97, 96], 0.12, Some(CoverColorClass::MonochromeDark)),
            [26, 26, 26]
        );

        // Warm gold cover gives warm tint (R > B).
        let warm = adaptive_tint_rgb(26, [214, 178, 128], 0.12, Some(CoverColorClass::Chromatic([214, 178, 128])));
        assert!(warm[0] > warm[2], "expected warm tint (R > B), got {warm:?}");

        // Smooth decay as animated_accent approaches monochrome (no snap).
        let mid_transition = adaptive_tint_rgb(26, [110, 104, 96], 0.12, Some(CoverColorClass::MonochromeDark));
        assert!(mid_transition[0] >= mid_transition[2]);
        assert!(mid_transition[0].saturating_sub(mid_transition[2]) <= warm[0].saturating_sub(warm[2]));
    }

    #[test]
    fn theme_share_code_roundtrip_preserves_settings() {
        let mut cfg = CustomStudioConfig::preset_midnight_frost();
        cfg.card_rounding = 20.5;
        cfg.dock_position = DockPos::Right;
        cfg.font_preset = FontPreset::Manrope;
        let code = cfg.export_share_code().expect("export must work");
        assert!(code.starts_with("NMBT1:"));
        let imported = CustomStudioConfig::import_share_code(&code).expect("import must work");
        assert_eq!(imported.preset_name, "Midnight Frost");
        assert!((imported.card_rounding - 20.5).abs() < 0.01);
        assert_eq!(imported.dock_position, DockPos::Right);
        assert_eq!(imported.font_preset, FontPreset::Manrope);

        // Legacy RC1: share codes must still import cleanly.
        let legacy = code.replacen("NMBT1:", "RC1:", 1);
        let from_legacy = CustomStudioConfig::import_share_code(&legacy).expect("RC1 must import");
        assert_eq!(from_legacy.preset_name, "Midnight Frost");

        assert_eq!(normalize_theme_key("thm-ab12cd"), Some("THM-AB12CD".to_string()));
        assert_eq!(normalize_theme_key("8f2k9"), Some("THM-8F2K9".to_string()));
        assert_eq!(normalize_theme_key("bad"), None);
    }
}
