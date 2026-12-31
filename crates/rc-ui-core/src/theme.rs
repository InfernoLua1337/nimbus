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
            Self::CustomTtf => "Свой TTF",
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
            Self::Transparent => "Стекло",
            Self::Solid => "Плотный",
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
            Self::Grid => "Плитка",
            Self::WideWave => "Волны",
            Self::CompactRows => "Список",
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
            Self::MirroredBars => "Зеркальная",
            Self::NeonCurve => "Линия",
            Self::LiveFftSpectrum => "FFT Спектр",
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
            Self::Left => "Слева",
            Self::IconsOnlyLeft => "Иконки",
            Self::Right => "Справа",
            Self::Top => "Сверху",
            Self::Bottom => "Снизу",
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
            Self::FloatingIsland => "Остров",
            Self::FullBottomBar => "Полоса",
            Self::CornerCapsule => "Капсула",
            Self::TopBar => "Сверху",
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
            Self::ShelvesAndCharts => "Подборки и тренды",
            Self::StreamPreview => "Свежее из подписок",
            Self::LikesQuickRow => "Недавние лайки",
            Self::OfflineReady => "Оффлайн на ПК",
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
        serde_json::to_string(&portable).context("Не удалось сериализовать тему")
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
            "Код темы слишком большой"
        );
        let b64_opt = trimmed
            .strip_prefix("NMBT1:")
            .or_else(|| trimmed.strip_prefix("RC1:"));
        let mut cfg: Self = if let Some(b64) = b64_opt {
            let b64_clean = b64.trim();
            anyhow::ensure!(
                b64_clean.len() <= MAX_THEME_BYTES,
                "Код темы превышает допустимый размер"
            );
            let compressed = URL_SAFE_NO_PAD
                .decode(b64_clean)
                .context("Некорректный формат кода темы")?;
            let dec = ZlibDecoder::new(&compressed[..]);
            let mut json = Vec::new();
            dec.take((MAX_THEME_BYTES + 1) as u64)
                .read_to_end(&mut json)
                .context("Не удалось распаковать код темы")?;
            anyhow::ensure!(
                json.len() <= MAX_THEME_BYTES,
                "Распакованная тема превышает допустимый размер"
            );
            serde_json::from_slice(&json).context("Повреждённая структура темы")?
        } else {
            anyhow::ensure!(
                trimmed.len() <= MAX_THEME_BYTES,
                "JSON темы превышает допустимый размер"
            );
            serde_json::from_str(trimmed)
                .map_err(|e| anyhow!("Ожидался код THM-..., NMBT1:... или JSON темы ({e})"))?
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

/// Классифицирует загруженную обложку трека по **доле насыщенных пикселей** (устойчиво к
/// одному маленькому яркому пятну вроде красного каблука, логотипа или оттенка кожи).
///
/// Возвращает:
/// - `None`, если изображение пустое / полностью прозрачное;
/// - `Some(CoverColorClass::MonochromeLight)` для белых / светло-серых обложек;
/// - `Some(CoverColorClass::MonochromeDark)` для тёмных Ч/Б / серых обложек;
/// - `Some(CoverColorClass::Chromatic([r, g, b]))` для цветных обложек.
pub fn classify_cover_colors(rgba: &[u8]) -> Option<CoverColorClass> {
    if rgba.len() < 16 {
        return None;
    }
    let mut buckets = [(0u64, 0u64, 0u64, 0u64); 12];
    let mut bucket_counts = [0usize; 12];
    let step = (rgba.len() / 4 / 1024).max(1) * 4;
    let mut total_sampled: usize = 0;
    let mut chromatic_count: usize = 0;
    let mut vivid_count: usize = 0;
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

        if sat > 0.35 && max_c > 0.18 && max_c < 0.96 {
            vivid_count += 1;
        }
        if sat > 0.22 && max_c > 0.15 && max_c < 0.97 {
            chromatic_count += 1;
            let hue = if delta < 0.0001 {
                0.0
            } else if (max_c - r).abs() < 0.001 {
                60.0 * (((g - b) / delta).rem_euclid(6.0))
            } else if (max_c - g).abs() < 0.001 {
                60.0 * (((b - r) / delta) + 2.0)
            } else {
                60.0 * (((r - g) / delta) + 4.0)
            };
            let idx = ((hue / 30.0).floor() as usize).min(11);
            let w = ((sat * sat * max_c) * 100.0) as u64 + 1;
            buckets[idx].0 += w;
            buckets[idx].1 += (rgba[i] as u64) * w;
            buckets[idx].2 += (rgba[i + 1] as u64) * w;
            buckets[idx].3 += (rgba[i + 2] as u64) * w;
            bucket_counts[idx] += 1;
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

    let chromatic_ratio = chromatic_count as f32 / total_sampled as f32;
    let vivid_ratio = vivid_count as f32 / total_sampled as f32;
    // Reject mostly white/black/grey covers where only a small patch (heel, logo, skin/beige) has color.
    if chromatic_ratio < 0.13 || (vivid_ratio < 0.04 && chromatic_ratio < 0.24) {
        return Some(mono);
    }

    let Some((best_idx, best)) = buckets.iter().enumerate().max_by_key(|(_, b)| b.0) else {
        return Some(mono);
    };
    if best.0 == 0 {
        return Some(mono);
    }
    let best_ratio = bucket_counts[best_idx] as f32 / total_sampled as f32;
    if best_ratio < 0.06 {
        return Some(mono);
    }
    let mut r = (best.1 / best.0) as f32;
    let mut g = (best.2 / best.0) as f32;
    let mut b = (best.3 / best.0) as f32;

    // Double-check resulting HSL saturation so dull brown/grey averages never masquerade as chromatic.
    let (rn, gn, bn) = (r / 255.0, g / 255.0, b / 255.0);
    let max_c = rn.max(gn).max(bn);
    let min_c = rn.min(gn).min(bn);
    let delta = max_c - min_c;
    let l = 0.5 * (max_c + min_c);
    let hsl_s = if delta <= 1e-5 {
        0.0
    } else if l > 0.5 {
        delta / (2.0 - max_c - min_c).max(1e-5)
    } else {
        delta / (max_c + min_c).max(1e-5)
    };
    if hsl_s < 0.22 {
        return Some(mono);
    }

    let lum = 0.299 * r + 0.587 * g + 0.114 * b;
    if lum < 110.0 {
        let boost = (120.0 / lum.max(25.0)).min(2.1);
        r = (r * boost).min(255.0);
        g = (g * boost).min(255.0);
        b = (b * boost).min(255.0);
    }

    Some(CoverColorClass::Chromatic([r as u8, g as u8, b as u8]))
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
