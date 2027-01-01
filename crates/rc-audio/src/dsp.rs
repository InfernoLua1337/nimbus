use rustfft::{Fft, FftPlanner, num_complex::Complex};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::sync::Arc;

pub const EQ_BANDS_HZ: [f32; 10] = [
    31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

pub const EQ_LABELS: [&str; 10] = [
    "31", "62", "125", "250", "500", "1K", "2K", "4K", "8K", "16K",
];

pub const SPECTRUM_BARS: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DspPreset {
    #[default]
    Flat,
    BassBoost,
    UltraBass,
    PhonkHard,
    Electronic,
    VocalClarity,
    SlowedReverb,
    Nightcore,
    Muffled,
    Vinyl,
    LoFiWarm,
    ClubHall,
    NightDrive,
    Custom,
}

impl DspPreset {
    pub fn title(self) -> &'static str {
        let loc = rc_net::loc;
        match self {
            Self::Flat => loc("Clean", "Чистый звук"),
            Self::BassBoost => "Bass Boost",
            Self::UltraBass => "Ultra Sub",
            Self::PhonkHard => "Phonk / Hard",
            Self::Electronic => "Electronic",
            Self::VocalClarity => loc("Vocal", "Вокал"),
            Self::SlowedReverb => "Slowed + Reverb",
            Self::Nightcore => "Nightcore",
            Self::Muffled => loc("Muffled", "За стеной"),
            Self::Vinyl => loc("Vinyl", "Винил"),
            Self::LoFiWarm => loc("Lo-Fi Warm", "Lo-Fi Тепло"),
            Self::ClubHall => loc("Club / Hall", "Клуб / Зал"),
            Self::NightDrive => loc("Night Drive", "Ночной драйв"),
            Self::Custom => loc("Custom", "Свой пресет"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DspConfig {
    #[serde(default)]
    pub preset: DspPreset,
    #[serde(default)]
    pub eq_enabled: bool,
    #[serde(default)]
    pub eq_gains_db: [f32; 10],
    #[serde(default = "eq_centers")]
    pub eq_centers: [f32;10],
    #[serde(default = "eq_widths")]
    pub eq_q: [f32;10],
    #[serde(default)]
    pub extra_eq: [[f32; 3]; 21],
    #[serde(default)]
    pub extra_count: usize,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default = "default_headroom")]
    pub auto_headroom: bool,
    #[serde(default)]
    pub bass_boost_db: f32,
    #[serde(default)]
    pub treble_boost_db: f32,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub preserve_pitch: bool,
    #[serde(default = "default_width")]
    pub stereo_width: f32,
    #[serde(default)]
    pub balance: f32,
    #[serde(default)]
    pub mono_mode: bool,
    #[serde(default)]
    pub lofi_warmth: f32,
    /// Muffled / "Behind the wall" effect (`0.0..=1.0`).
    #[serde(default)]
    pub muffled_amount: f32,
    /// Vinyl saturation, gentle high roll-off, and procedural crackle (`0.0..=1.0`).
    #[serde(default)]
    pub vinyl_amount: f32,
    #[serde(default)]
    pub compressor_enabled: bool,
    #[serde(default)]
    pub reverb_enabled: bool,
    #[serde(default = "default_room")]
    pub reverb_room: f32,
    #[serde(default = "default_wet")]
    pub reverb_wet: f32,
    #[serde(default = "default_damp")]
    pub reverb_damp: f32,
    /// Adaptive / EBU R128 loudness normalization (ReplayGain-style smooth leveler).
    #[serde(default)]
    pub normalize_loudness: bool,
    /// Target integrated loudness level in LUFS (e.g. -14.0 LUFS for streaming, -16..-11 LUFS).
    #[serde(default = "default_target_lufs")]
    pub target_lufs: f32,
    /// Smooth crossfade duration between tracks in seconds (`0.0..=12.0`).
    #[serde(default)]
    pub crossfade_secs: f32,
    /// Skip leading and trailing near-silence (`< -48 dBFS`) automatically.
    #[serde(default)]
    pub skip_silence: bool,
    /// Smart Automix / Sweet Fades: auto-trim silence + smooth 4.5s equal-power crossfade.
    #[serde(default)]
    pub sweet_fades: bool,
    /// Prefer low-latency WASAPI Exclusive stream config when supported (falls back to Shared).
    #[serde(default)]
    pub wasapi_exclusive: bool,
}

fn eq_centers() -> [f32;10] { EQ_BANDS_HZ }
fn eq_widths() -> [f32;10] { [1.41;10] }
fn default_headroom() -> bool { true }

fn default_speed() -> f32 {
    1.0
}
fn default_width() -> f32 {
    1.0
}
fn default_room() -> f32 {
    0.72
}
fn default_wet() -> f32 {
    0.30
}
fn default_damp() -> f32 {
    0.40
}
fn default_target_lufs() -> f32 {
    -14.0
}

impl Default for DspConfig {
    fn default() -> Self {
        Self::from_preset(DspPreset::Flat)
    }
}

impl DspConfig {
    // Estimate peak gain independently for bass, mid and treble bands,
    // compensating gently above +3 dB so boosts stay rich and punchy.
    pub fn headroom_db(&self) -> f32 {
        if !self.auto_headroom {
            return 0.0;
        }
        let bass = self.bass_boost_db.clamp(0.0, 12.0);
        let treble = self.treble_boost_db.clamp(0.0, 10.0);
        let mut peak = bass.max(treble);
        if self.eq_enabled {
            for &[freq, gain, _] in self.extra_eq.iter().take(self.extra_count) {
                let shelf = if freq <= 125.0 {
                    bass
                } else if freq >= 8000.0 {
                    treble
                } else {
                    0.0
                };
                peak = peak.max(gain.clamp(-12.0, 12.0) + shelf);
            }
            for (&freq, &gain) in self.eq_centers.iter().zip(&self.eq_gains_db) {
                let shelf = if freq <= 125.0 {
                    bass
                } else if freq >= 8000.0 {
                    treble
                } else {
                    0.0
                };
                peak = peak.max(gain.clamp(-12.0, 12.0) + shelf);
            }
        }
        if peak <= 3.0 {
            0.0
        } else {
            ((peak - 3.0) * 0.5).clamp(0.0, 6.0)
        }
    }

    /// Evaluates the exact cascaded EQ magnitude response in dB at `freq_hz` (matches live f64 biquad DSP 1:1).
    pub fn frequency_response_db(&self, sample_rate: f32, freq_hz: f32) -> f32 {
        let sr = (sample_rate as f64).max(8000.0);
        let f = (freq_hz as f64).clamp(16.0, sr * 0.48);
        let w = 2.0 * std::f64::consts::PI * f / sr;
        let phi = (w * 0.5).sin().powi(2);

        let biquad_db = |b: &Biquad| -> f64 {
            // Numerically stable half-angle formulation (eliminates catastrophic cancellation at low Hz).
            let num = ((b.b0 + b.b1 + b.b2).powi(2)
                - 4.0 * (b.b0 * b.b1 + 4.0 * b.b0 * b.b2 + b.b1 * b.b2) * phi
                + 16.0 * b.b0 * b.b2 * phi * phi)
                .max(1e-24);
            let den = ((1.0 + b.a1 + b.a2).powi(2)
                - 4.0 * (b.a1 + 4.0 * b.a2 + b.a1 * b.a2) * phi
                + 16.0 * b.a2 * phi * phi)
                .max(1e-24);
            10.0 * (num / den).log10()
        };

        let mut total_db = 0.0_f64;
        if self.eq_enabled {
            for i in 0..10 {
                let g = (self.eq_gains_db[i] as f64).clamp(-12.0, 12.0);
                if g.abs() > 0.05 {
                    let mut b = Biquad::default();
                    b.set_peaking(
                        sr,
                        (self.eq_centers[i] as f64).clamp(20.0, 20000.0),
                        (self.eq_q[i] as f64).clamp(0.3, 8.0),
                        g,
                    );
                    total_db += biquad_db(&b);
                }
            }
            for &[hz, gain, q] in self.extra_eq.iter().take(self.extra_count) {
                let g = (gain as f64).clamp(-12.0, 12.0);
                if g.abs() > 0.05 {
                    let mut b = Biquad::default();
                    b.set_peaking(
                        sr,
                        (hz as f64).clamp(20.0, 20000.0),
                        (q as f64).clamp(0.3, 8.0),
                        g,
                    );
                    total_db += biquad_db(&b);
                }
            }
        }
        if self.bass_boost_db.abs() > 0.05 {
            let mut b = Biquad::default();
            b.set_low_shelf(sr, 78.0, (self.bass_boost_db as f64).clamp(0.0, 12.0));
            total_db += biquad_db(&b);
        }
        if self.treble_boost_db.abs() > 0.05 {
            let mut b = Biquad::default();
            b.set_high_shelf(sr, 8500.0, (self.treble_boost_db as f64).clamp(-6.0, 10.0));
            total_db += biquad_db(&b);
        }
        total_db.clamp(-18.0, 18.0) as f32
    }

    pub fn set_band_count(&mut self, count: usize) {
        if !matches!(count, 10 | 15 | 31) { return; }
        self.extra_count = count - 10;
        let q = if count == 31 { 4.32 } else if count == 15 { 2.14 } else { 1.41 };
        for i in 0..count {
            let hz = 20.0 * 1000_f32.powf(i as f32 / (count-1) as f32);
            if i < 10 {
                self.eq_centers[i] = if count == 10 { EQ_BANDS_HZ[i] } else { hz };
                self.eq_q[i] = q;
                self.eq_gains_db[i] = 0.0;
            } else {
                self.extra_eq[i-10] = [hz,0.0,q];
            }
        }
        self.eq_enabled = true;
        self.preset = DspPreset::Custom;
    }

    pub fn import_apo(&mut self, text: &str) -> Result<(), &'static str> {
        let mut next = self.clone();
        next.set_band_count(10);
        let mut n = 0;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() { continue; }
            let (_, body) = line
                .split_once(':')
                .ok_or_else(|| rc_net::loc("Expected Equalizer APO format", "Ожидается формат Equalizer APO"))?;
            let fields: Vec<_> = body.split_whitespace().collect();
            let number = |s: &str, min: f32, max: f32| {
                s.parse::<f32>()
                    .ok()
                    .filter(|v| (min..=max).contains(v))
                    .ok_or_else(|| rc_net::loc("Value out of range", "Значение вне диапазона"))
            };
            if line.starts_with("Preamp:") {
                next.preamp_db = number(
                    fields
                        .first()
                        .ok_or_else(|| rc_net::loc("Missing preamp gain", "Нет усиления"))?,
                    -12.0,
                    12.0,
                )?;
                continue;
            }
            if !line.starts_with("Filter ") {
                return Err(rc_net::loc(
                    "Only Preamp and Filter PK are supported",
                    "Поддерживаются только Preamp и Filter PK",
                ));
            }
            if fields.first() == Some(&"OFF") { continue; }
            let ["ON","PK","Fc",hz,"Hz","Gain",gain,"dB","Q",q] = fields.as_slice()
                else {
                    return Err(rc_net::loc(
                        "Only PK filters are supported",
                        "Поддерживаются только фильтры PK",
                    ));
                };
            if n == 31 {
                return Err(rc_net::loc("Maximum 31 filters", "Максимум 31 фильтр"));
            }
            let row = [number(hz,20.0,20000.0)?,number(gain,-12.0,12.0)?,number(q,0.3,8.0)?];
            if n < 10 { next.eq_centers[n]=row[0]; next.eq_gains_db[n]=row[1]; next.eq_q[n]=row[2]; }
            else { next.extra_eq[n-10]=row; next.extra_count=n-9; }
            n+=1;
        }
        if n == 0 {
            return Err(rc_net::loc("No active filters", "Нет активных фильтров"));
        }
        *self = next;
        Ok(())
    }

    pub fn is_fx_active(&self) -> bool {
        (self.speed - 1.0).abs() > 0.01
            || (self.reverb_enabled && self.reverb_wet > 0.005)
            || self.muffled_amount > 0.005
            || self.vinyl_amount > 0.005
    }

    fn base(preset: DspPreset) -> Self {
        Self {
            preset,
            eq_enabled: false,
            eq_gains_db: [0.0; 10],
            eq_centers: eq_centers(),
            eq_q: eq_widths(),
            extra_eq: [[0.0; 3]; 21],
            extra_count: 0,
            preamp_db: 0.0,
            auto_headroom: true,
            bass_boost_db: 0.0,
            treble_boost_db: 0.0,
            speed: 1.0,
            preserve_pitch: false,
            stereo_width: 1.0,
            balance: 0.0,
            mono_mode: false,
            lofi_warmth: 0.0,
            muffled_amount: 0.0,
            vinyl_amount: 0.0,
            compressor_enabled: false,
            reverb_enabled: false,
            reverb_room: 0.72,
            reverb_wet: 0.30,
            reverb_damp: 0.40,
            normalize_loudness: false,
            target_lufs: default_target_lufs(),
            crossfade_secs: 0.0,
            skip_silence: false,
            sweet_fades: false,
            wasapi_exclusive: false,
        }
    }

    pub fn from_preset(preset: DspPreset) -> Self {
        let mut s = Self::base(preset);
        match preset {
            DspPreset::Flat => {
                s.speed = 1.0;
                s.preserve_pitch = false;
                s.reverb_enabled = false;
                s.reverb_wet = 0.0;
                s
            }
            DspPreset::Custom => s,
            DspPreset::BassBoost => {
                // Balanced Spotify-style lift: punchy sub/bass, gentle warmth, mud cut, subtle air.
                s.eq_enabled = true;
                s.eq_gains_db = [4.5, 4.0, 1.5, -1.5, -0.5, 0.0, 0.0, 0.5, 1.5, 2.0];
                s.bass_boost_db = 0.0;
                s.treble_boost_db = 0.0;
                s
            }
            DspPreset::UltraBass => {
                // Deep club subweight with clean mid scoop and gentle dynamics control.
                s.eq_enabled = true;
                s.eq_gains_db = [7.0, 6.0, 2.5, -2.0, -1.5, -0.5, 0.5, 1.0, 1.5, 1.5];
                s.bass_boost_db = 1.5;
                s.treble_boost_db = 0.0;
                s.compressor_enabled = true;
                s
            }
            DspPreset::PhonkHard => {
                // Controlled punchy sub + cowbell/mid presence + crispy non-clipping highs.
                s.eq_enabled = true;
                s.eq_gains_db = [5.5, 4.5, 1.0, -2.0, -1.0, 1.0, 2.5, 3.0, 2.5, 1.5];
                s.bass_boost_db = 1.0;
                s.treble_boost_db = 0.0;
                s.stereo_width = 1.14;
                s.compressor_enabled = true;
                s
            }
            DspPreset::Electronic => {
                // Classic musical V-curve: tight sub, clean low-mid dip, sparkling presence/air.
                s.eq_enabled = true;
                s.eq_gains_db = [4.5, 3.5, 0.5, -1.5, -1.5, 0.0, 1.0, 2.0, 3.0, 3.5];
                s.bass_boost_db = 0.0;
                s.treble_boost_db = 0.0;
                s.stereo_width = 1.18;
                s
            }
            DspPreset::VocalClarity => {
                // Gentle low-rumble cut, warm natural body, focused 1-4 kHz presence, airy top.
                s.eq_enabled = true;
                s.eq_gains_db = [-3.0, -2.0, -0.5, 0.5, 1.5, 3.0, 3.5, 2.5, 1.5, 1.0];
                s.bass_boost_db = 0.0;
                s.treble_boost_db = 0.0;
                s
            }
            DspPreset::SlowedReverb => {
                s.eq_enabled = true;
                s.eq_gains_db = [3.0, 2.5, 1.5, 0.5, 0.0, -0.5, -1.0, -0.5, 0.5, 1.0];
                s.bass_boost_db = 3.0;
                s.speed = 0.85;
                s.preserve_pitch = false;
                s.stereo_width = 1.28;
                s.reverb_enabled = true;
                s.reverb_room = 0.84;
                s.reverb_wet = 0.35;
                s.reverb_damp = 0.48;
                s
            }
            DspPreset::Nightcore => {
                s.eq_enabled = true;
                s.eq_gains_db = [2.0, 1.5, 0.5, 0.0, 0.5, 1.5, 2.5, 3.0, 3.0, 2.5];
                s.bass_boost_db = 1.5;
                s.treble_boost_db = 2.0;
                s.speed = 1.25;
                s.preserve_pitch = false;
                s.reverb_enabled = false;
                s.reverb_wet = 0.0;
                s
            }
            DspPreset::Muffled => {
                s.muffled_amount = 0.78;
                s
            }
            DspPreset::Vinyl => {
                s.vinyl_amount = 0.65;
                s
            }
            DspPreset::LoFiWarm => {
                // Cozy warm low-mids, smoothly rolled-off highs, subtle tape saturation & room.
                s.eq_enabled = true;
                s.eq_gains_db = [1.5, 2.5, 2.0, 1.0, 0.0, -1.0, -2.5, -4.0, -5.5, -6.5];
                s.bass_boost_db = 0.0;
                s.treble_boost_db = 0.0;
                s.lofi_warmth = 0.40;
                s.reverb_enabled = true;
                s.reverb_room = 0.52;
                s.reverb_wet = 0.14;
                s.reverb_damp = 0.58;
                s
            }
            DspPreset::ClubHall => {
                // Wide punchy sub, slight scooped mids, natural live hall ambience.
                s.eq_enabled = true;
                s.eq_gains_db = [4.5, 3.5, 1.0, -1.5, -1.0, 0.0, 1.0, 1.5, 2.0, 1.5];
                s.bass_boost_db = 0.5;
                s.treble_boost_db = 0.0;
                s.stereo_width = 1.30;
                s.reverb_enabled = true;
                s.reverb_room = 0.85;
                s.reverb_wet = 0.22;
                s.reverb_damp = 0.44;
                s
            }
            DspPreset::NightDrive => {
                // Smooth warm bass, gentle vocal presence, relaxed treble, subtle space.
                s.eq_enabled = true;
                s.eq_gains_db = [3.5, 3.0, 1.5, -0.5, -0.5, 0.5, 1.0, 0.5, -0.5, -1.0];
                s.bass_boost_db = 0.0;
                s.treble_boost_db = 0.0;
                s.stereo_width = 1.22;
                s.reverb_enabled = true;
                s.reverb_room = 0.72;
                s.reverb_wet = 0.16;
                s.reverb_damp = 0.52;
                s.normalize_loudness = true;
                s
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }
}

#[inline(always)]
fn finite_clamp(v: f32, def: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { def }
}

#[inline(always)]
fn finite_clamp_f64(v: f64, def: f64, lo: f64, hi: f64) -> f64 {
    if v.is_finite() { v.clamp(lo, hi) } else { def }
}

#[inline(always)]
fn flush_denormal(x: f32) -> f32 {
    if !x.is_finite() || x.abs() < 1e-20 {
        0.0
    } else {
        x
    }
}

#[inline(always)]
fn flush_denormal_f64(x: f64) -> f64 {
    if !x.is_finite() || x.abs() < 1e-30 {
        0.0
    } else {
        x
    }
}

impl Biquad {
    fn set_peaking(&mut self, sample_rate: f64, freq: f64, q: f64, gain_db: f64) {
        let sr = sample_rate.max(8000.0);
        let clamped_f = finite_clamp_f64(freq, 1000.0, 20.0, sr * 0.45);
        let safe_q = finite_clamp_f64(q, 1.0, 0.3, 8.0);
        let safe_gain = finite_clamp_f64(gain_db, 0.0, -12.0, 12.0);
        if safe_gain.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0_f64.powf(safe_gain / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * clamped_f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * safe_q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_low_shelf(&mut self, sample_rate: f64, freq: f64, gain_db: f64) {
        let sr = sample_rate.max(8000.0);
        let safe_gain = finite_clamp_f64(gain_db, 0.0, -12.0, 12.0);
        if safe_gain.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0_f64.powf(safe_gain / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * finite_clamp_f64(freq, 78.0, 25.0, sr * 0.4) / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / 2.0 * 2.0_f64.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_high_shelf(&mut self, sample_rate: f64, freq: f64, gain_db: f64) {
        let sr = sample_rate.max(8000.0);
        let safe_gain = finite_clamp_f64(gain_db, 0.0, -12.0, 12.0);
        if safe_gain.abs() < 0.05 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0_f64.powf(safe_gain / 40.0);
        let w0 =
            2.0 * std::f64::consts::PI * finite_clamp_f64(freq, 8500.0, 1000.0, sr * 0.44) / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / 2.0 * 2.0_f64.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_low_pass(&mut self, sample_rate: f64, cutoff_hz: f64) {
        let sr = sample_rate.max(8000.0);
        let w0 =
            2.0 * std::f64::consts::PI * finite_clamp_f64(cutoff_hz, 8000.0, 600.0, sr * 0.44) / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_low_pass_wide(&mut self, sample_rate: f64, cutoff_hz: f64, q: f64) {
        let sr = sample_rate.max(8000.0);
        let w0 =
            2.0 * std::f64::consts::PI * finite_clamp_f64(cutoff_hz, 80.0, 20.0, sr * 0.44) / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    fn set_high_pass(&mut self, sample_rate: f64, cutoff_hz: f64, q: f64) {
        let sr = sample_rate.max(8000.0);
        let w0 =
            2.0 * std::f64::consts::PI * finite_clamp_f64(cutoff_hz, 38.0, 15.0, sr * 0.44) / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b2 / a0;
        self.a1 = a1 / a0;
        self.a2 = a2 / a0;
    }

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let x = flush_denormal(x) as f64;
        let y = flush_denormal_f64(self.b0 * x + self.z1);
        self.z1 = flush_denormal_f64(self.b1 * x - self.a1 * y + self.z2);
        self.z2 = flush_denormal_f64(self.b2 * x - self.a2 * y);
        y as f32
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(delay_samples: usize) -> Self {
        Self {
            buf: vec![0.0; delay_samples.max(32)],
            idx: 0,
            filter_store: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter_store = flush_denormal(out * (1.0 - damp) + self.filter_store * damp);
        self.buf[self.idx] = flush_denormal(input + self.filter_store * feedback);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.filter_store = 0.0;
    }
}

struct AllpassFilter {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassFilter {
    fn new(delay_samples: usize) -> Self {
        Self {
            buf: vec![0.0; delay_samples.max(16)],
            idx: 0,
        }
    }

    #[inline(always)]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let v = flush_denormal(input + buf_out * 0.5);
        let out = flush_denormal(buf_out - v * 0.5);
        self.buf[self.idx] = v;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// Full stereo Freeverb/Schroeder algorithmic reverb:
/// 8 parallel lowpass-damped comb filters + 4 series unity-gain allpass diffusers per channel
/// with stereo delay spread (+23 samples at 44.1 kHz), scaled to `sample_rate` and denormal-safe.
struct StereoReverb {
    combs_l: [CombFilter; 8],
    combs_r: [CombFilter; 8],
    allpass_l: [AllpassFilter; 4],
    allpass_r: [AllpassFilter; 4],
}

impl StereoReverb {
    fn new(sample_rate: f32) -> Self {
        let scale = sample_rate.max(8000.0) / 44100.0;
        let s = |n: usize| ((n as f32) * scale).round() as usize;
        const COMB_L: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const AP_L: [usize; 4] = [556, 441, 341, 225];
        const SPREAD: usize = 23;
        Self {
            combs_l: std::array::from_fn(|i| CombFilter::new(s(COMB_L[i]))),
            combs_r: std::array::from_fn(|i| CombFilter::new(s(COMB_L[i] + SPREAD))),
            allpass_l: std::array::from_fn(|i| AllpassFilter::new(s(AP_L[i]))),
            allpass_r: std::array::from_fn(|i| AllpassFilter::new(s(AP_L[i] + SPREAD))),
        }
    }

    #[inline(always)]
    fn process(&mut self, l: f32, r: f32, room: f32, damp: f32, wet: f32) -> (f32, f32) {
        let fb = finite_clamp(room, 0.72, 0.15, 0.96);
        let d = finite_clamp(damp, 0.45, 0.05, 0.85);
        let w = finite_clamp(wet, 0.0, 0.0, 1.0);

        // Energy-compensated stereo feed so decay sweeps (0.15..=0.96) keep balanced loudness
        // and 100% wet sounds lush without clipping or volume drop.
        let in_scale = 0.24 * (1.0 - fb * fb).sqrt().max(0.22);
        let mono = 0.5 * (l + r);
        let in_l = flush_denormal((l * 0.72 + mono * 0.28) * in_scale);
        let in_r = flush_denormal((r * 0.72 + mono * 0.28) * in_scale);

        let mut out_l = 0.0_f32;
        let mut out_r = 0.0_f32;
        for c in &mut self.combs_l {
            out_l += c.process(in_l, fb, d);
        }
        for c in &mut self.combs_r {
            out_r += c.process(in_r, fb, d);
        }
        for ap in &mut self.allpass_l {
            out_l = ap.process(out_l);
        }
        for ap in &mut self.allpass_r {
            out_r = ap.process(out_r);
        }

        // Gentle soft saturation protects pure-wet tails on loud transients while staying transparent below peak.
        out_l = flush_denormal((out_l * 0.85).tanh() / 0.85);
        out_r = flush_denormal((out_r * 0.85).tanh() / 0.85);

        // Equal-power dry/wet blend so 0% is pure dry, 100% is pure lush wet, with no mid-sweep dip.
        let theta = w * std::f32::consts::FRAC_PI_2;
        let (wet_g, dry_g) = theta.sin_cos();
        let wet_g = wet_g.clamp(0.0, 1.0);
        let dry_g = dry_g.clamp(0.0, 1.0);
        (l * dry_g + out_l * wet_g, r * dry_g + out_r * wet_g)
    }

    fn clear(&mut self) {
        for c in &mut self.combs_l {
            c.clear();
        }
        for c in &mut self.combs_r {
            c.clear();
        }
        for a in &mut self.allpass_l {
            a.clear();
        }
        for a in &mut self.allpass_r {
            a.clear();
        }
    }
}

/// Lock-free, zero-allocation real-time WSOLA (Waveform Similarity Overlap-Add) time-stretcher.
/// Pre-allocates a periodic Hann window (50% overlap -> exact COLA = 1.0) and correlation template
/// once at stream creation, reading grains at pitch-preserving rate `in_sr / out_sr` while keeping
/// synthesis locked to the caller's nominal playhead `pos` (advancing at `current_speed`).
pub struct WsolaStretcher {
    win_len: usize,
    syn_hop: usize,
    search_len: usize,
    corr_len: usize,
    hann: Vec<f32>,
    template: Vec<f32>,
    phase: usize,
    grain_a_start: f64,
    grain_b_start: f64,
    initialized: bool,
}

impl WsolaStretcher {
    pub fn new(out_sample_rate: u32) -> Self {
        let sr = out_sample_rate.max(8_000) as f32;
        // ~48 ms periodic Hann window (even length so syn_hop = win_len / 2 gives exact COLA = 1.0)
        let win_len = (((sr * 0.048).round() as usize).clamp(512, 4096)) & !1;
        let syn_hop = win_len / 2;
        // ±12 ms correlation search radius covers >1 full period down to ~83 Hz
        let search_len = ((sr * 0.012).round() as usize).clamp(128, 1024);
        let corr_len = (syn_hop / 2).clamp(128, 640);
        let mut hann = vec![0.0_f32; win_len];
        let denom = win_len as f32;
        for (i, w) in hann.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / denom).cos());
        }
        Self {
            win_len,
            syn_hop,
            search_len,
            corr_len,
            hann,
            template: vec![0.0_f32; corr_len],
            phase: 0,
            grain_a_start: 0.0,
            grain_b_start: 0.0,
            initialized: false,
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        self.phase = 0;
        self.grain_a_start = 0.0;
        self.grain_b_start = 0.0;
        self.initialized = false;
    }

    /// Synthesizes one pitch-preserved stereo frame around nominal source position `pos`.
    /// Performs zero heap allocations. Callers should advance `pos += (in_sr / out_sr) * speed`
    /// after each rendered output frame so progress and lyrics stay strictly synchronized.
    #[inline]
    pub fn process_frame<FS, FM>(
        &mut self,
        pos: f64,
        pitch_step: f64,
        total_frames: usize,
        mut read_stereo: FS,
        mut read_mono_nearest: FM,
    ) -> Option<(f32, f32)>
    where
        FS: FnMut(f64) -> Option<(f32, f32)>,
        FM: FnMut(usize) -> Option<f32>,
    {
        if !self.initialized {
            self.grain_a_start = pos - (self.syn_hop as f64) * pitch_step;
            self.grain_b_start = pos;
            self.phase = 0;
            self.initialized = true;
        }

        if self.phase >= self.syn_hop {
            // Grain B just reached off_b == syn_hop (weight == 1.0); promote it to grain A.
            self.grain_a_start = self.grain_b_start;
            let natural_next = self.grain_a_start + (self.syn_hop as f64) * pitch_step;
            self.grain_b_start = self.find_best_offset(
                natural_next,
                pos,
                pitch_step,
                total_frames,
                &mut read_mono_nearest,
            );
            self.phase = 0;
        }

        let off_a = self.syn_hop + self.phase;
        let off_b = self.phase;
        let w_a = self.hann[off_a];
        let w_b = self.hann[off_b];

        let src_a = self.grain_a_start + (off_a as f64) * pitch_step;
        let src_b = self.grain_b_start + (off_b as f64) * pitch_step;
        let sample_a = read_stereo(src_a);
        let sample_b = read_stereo(src_b);

        self.phase += 1;

        match (sample_a, sample_b) {
            (Some((al, ar)), Some((bl, br))) => Some((al * w_a + bl * w_b, ar * w_a + br * w_b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn find_best_offset<FM>(
        &mut self,
        natural_next: f64,
        target_pos: f64,
        pitch_step: f64,
        total_frames: usize,
        read_mono_nearest: &mut FM,
    ) -> f64
    where
        FM: FnMut(usize) -> Option<f32>,
    {
        let max_valid = if total_frames > 0 {
            (total_frames as f64 - (self.win_len as f64) * pitch_step - 2.0).max(0.0)
        } else {
            f64::MAX
        };
        let clamped_target = target_pos.clamp(0.0, max_valid);

        let mut template_energy = 0.0_f32;
        for k in 0..self.corr_len {
            let s_pos = natural_next + (k as f64) * pitch_step;
            let sample = if s_pos >= 0.0 {
                read_mono_nearest(s_pos.round() as usize).unwrap_or(0.0)
            } else {
                0.0
            };
            self.template[k] = sample;
            template_energy += sample * sample;
        }
        if template_energy < 1e-8 {
            return clamped_target;
        }

        let search_src = (self.search_len as f64) * pitch_step;
        let min_cand = (clamped_target - search_src).max(0.0);
        let max_cand = (clamped_target + search_src).min(max_valid);
        if max_cand <= min_cand {
            return clamped_target;
        }

        let eval_similarity = |cand_start: f64, stride: usize, read_mono: &mut FM| -> Option<f32> {
            let mut dot = 0.0_f32;
            let mut e_t = 0.0_f32;
            let mut e_c = 0.0_f32;
            let mut seen = 0usize;
            let mut k = 0usize;
            while k < self.corr_len {
                let c_pos = cand_start + (k as f64) * pitch_step;
                if c_pos < 0.0 {
                    return None;
                }
                let c = read_mono(c_pos.round() as usize)?;
                let t = self.template[k];
                dot += t * c;
                e_t += t * t;
                e_c += c * c;
                seen += 1;
                k += stride;
            }
            if seen == 0 {
                None
            } else {
                // Dice/L2 waveform similarity: maximized only when BOTH phase and amplitude match.
                Some((2.0 * dot) / (e_t + e_c + 1e-9))
            }
        };

        // Stage 1: coarse search (step = 8 source frames, correlation stride = 4)
        let mut best_cand = clamped_target;
        let mut best_score = f32::NEG_INFINITY;
        let mut cand = min_cand;
        let coarse_step = (8.0 * pitch_step).max(1.0);
        while cand <= max_cand {
            if let Some(score) = eval_similarity(cand, 4, read_mono_nearest)
                && score > best_score
            {
                best_score = score;
                best_cand = cand;
            }
            cand += coarse_step;
        }

        // Stage 2: sample-accurate fine refinement around best coarse match (stride = 2)
        let fine_radius = coarse_step;
        let fine_min = (best_cand - fine_radius).max(min_cand);
        let fine_max = (best_cand + fine_radius).min(max_cand);
        let mut f_cand = fine_min;
        while f_cand <= fine_max {
            if let Some(score) = eval_similarity(f_cand, 2, read_mono_nearest)
                && score > best_score
            {
                best_score = score;
                best_cand = f_cand;
            }
            f_cand += 1.0;
        }

        if best_score.is_finite() {
            best_cand
        } else {
            clamped_target
        }
    }
}

/// ITU-R BS.1770-4 / EBU R128 integrated loudness (LUFS) & sample peak analyzer.
/// Uses K-weighting (Stage 1 pre-filter shelf +4 dB @ 1681 Hz, Stage 2 RLB high-pass @ 38 Hz),
/// 400 ms gating blocks with 75% overlap (100 ms hop), absolute gate (-70 LUFS), and relative gate (-10 LU).
pub struct LoudnessAnalyzer {
    stage1_l: Biquad,
    stage1_r: Biquad,
    stage2_l: Biquad,
    stage2_r: Biquad,
    hop_frames: usize,
    hop_energy_sum: f64,
    hop_frames_seen: usize,
    recent_hops: [f64; 4],
    recent_hops_count: usize,
    block_powers: Vec<f64>,
    peak_abs: f32,
}

impl LoudnessAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f64;
        let mut stage1_l = Biquad::default();
        let mut stage1_r = Biquad::default();
        stage1_l.set_high_shelf(sr, 1681.97, 4.0);
        stage1_r.set_high_shelf(sr, 1681.97, 4.0);

        let mut stage2_l = Biquad::default();
        let mut stage2_r = Biquad::default();
        stage2_l.set_high_pass(sr, 38.135, 0.5003);
        stage2_r.set_high_pass(sr, 38.135, 0.5003);

        let hop_frames = (sr * 0.1).round().max(1.0) as usize;
        Self {
            stage1_l,
            stage1_r,
            stage2_l,
            stage2_r,
            hop_frames,
            hop_energy_sum: 0.0,
            hop_frames_seen: 0,
            recent_hops: [0.0; 4],
            recent_hops_count: 0,
            block_powers: Vec::new(),
            peak_abs: 0.0,
        }
    }

    pub fn feed_stereo_interleaved(&mut self, pcm: &[f32]) {
        for &[l, r] in pcm.as_chunks::<2>().0 {
            if l.is_finite() {
                self.peak_abs = self.peak_abs.max(l.abs());
            }
            if r.is_finite() {
                self.peak_abs = self.peak_abs.max(r.abs());
            }
            let fl = self.stage2_l.process(self.stage1_l.process(if l.is_finite() { l } else { 0.0 })) as f64;
            let fr = self.stage2_r.process(self.stage1_r.process(if r.is_finite() { r } else { 0.0 })) as f64;
            self.hop_energy_sum += fl * fl + fr * fr;
            self.hop_frames_seen += 1;
            if self.hop_frames_seen >= self.hop_frames {
                let hop_mean = self.hop_energy_sum / self.hop_frames_seen as f64;
                self.hop_energy_sum = 0.0;
                self.hop_frames_seen = 0;

                self.recent_hops[self.recent_hops_count % 4] = hop_mean;
                self.recent_hops_count += 1;
                if self.recent_hops_count >= 4 {
                    let block_power = (self.recent_hops[0]
                        + self.recent_hops[1]
                        + self.recent_hops[2]
                        + self.recent_hops[3])
                        * 0.25;
                    // Absolute gate threshold: -70 LUFS -> power > 10^((-70 + 0.691)/10)
                    const ABS_GATE_POWER: f64 = 1.172_46e-7;
                    if block_power > ABS_GATE_POWER {
                        self.block_powers.push(block_power);
                    }
                }
            }
        }
    }

    /// Computes ITU-R BS.1770-4 gated integrated loudness in LUFS, or `None` if track is silent / too short.
    pub fn integrated_lufs(&self) -> Option<f32> {
        if self.block_powers.is_empty() {
            return None;
        }
        let ungated_mean = self.block_powers.iter().sum::<f64>() / self.block_powers.len() as f64;
        if ungated_mean <= 0.0 {
            return None;
        }
        // Relative gate: -10 LU below ungated mean (power factor 0.1)
        let rel_threshold = ungated_mean * 0.1;
        let mut sum = 0.0_f64;
        let mut count = 0usize;
        for &p in &self.block_powers {
            if p >= rel_threshold {
                sum += p;
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let gated_mean = sum / count as f64;
        let lufs = -0.691 + 10.0 * gated_mean.log10();
        if lufs.is_finite() {
            Some((lufs as f32).clamp(-70.0, 0.0))
        } else {
            None
        }
    }

    pub fn true_peak_db(&self) -> f32 {
        if self.peak_abs <= 1e-6 {
            -120.0
        } else {
            20.0 * self.peak_abs.log10()
        }
    }
}

/// Полный живой DSP-процессор стерео-потока + FFT-анализатор спектра.
/// Independent bandpass energy tracker with 4th-order Butterworth isolation,
/// tilt compensation, rolling peak auto-gain, noise-floor gate, and optional onset transient.
#[derive(Clone, Copy)]
struct BandTracker {
    hp1: Biquad,
    hp2: Biquad,
    lp1: Biquad,
    lp2: Biquad,
    env_sq: f32,
    atk_c: f32,
    rel_c: f32,
    slow_ema: f32,
    slow_c: f32,
    peak: f32,
    peak_decay_c: f32,
    min_peak: f32,
    noise_floor: f32,
    tilt_gain: f32,
    level_mix: f32,
    onset_gain: f32,
    pub output: f32,
}

impl BandTracker {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sr: f32,
        lo_hz: f64,
        hi_hz: f64,
        atk_s: f32,
        rel_s: f32,
        slow_s: f32,
        peak_decay_s: f32,
        min_peak: f32,
        noise_floor: f32,
        tilt_gain: f32,
        level_mix: f32,
        onset_gain: f32,
    ) -> Self {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let max_f = (sr as f64 * 0.44).max(lo_hz + 50.0);
        let safe_hi = hi_hz.min(max_f);
        let mut hp1 = Biquad::default();
        let mut hp2 = Biquad::default();
        hp1.set_high_pass(sr as f64, lo_hz, q);
        hp2.set_high_pass(sr as f64, lo_hz, q);
        let mut lp1 = Biquad::default();
        let mut lp2 = Biquad::default();
        lp1.set_low_pass_wide(sr as f64, safe_hi, q);
        lp2.set_low_pass_wide(sr as f64, safe_hi, q);
        Self {
            hp1,
            hp2,
            lp1,
            lp2,
            env_sq: 0.0,
            atk_c: 1.0 - (-1.0 / (sr * atk_s.max(0.001))).exp(),
            rel_c: 1.0 - (-1.0 / (sr * rel_s.max(0.005))).exp(),
            slow_ema: 0.0,
            slow_c: 1.0 - (-1.0 / (sr * slow_s.max(0.05))).exp(),
            peak: min_peak,
            peak_decay_c: 1.0 - (-1.0 / (sr * peak_decay_s.max(0.2))).exp(),
            min_peak,
            noise_floor,
            tilt_gain,
            level_mix,
            onset_gain,
            output: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, mono: f32) -> f32 {
        let y = self
            .lp2
            .process(self.lp1.process(self.hp2.process(self.hp1.process(mono))));
        let sq = flush_denormal(y * y);
        let c = if sq > self.env_sq { self.atk_c } else { self.rel_c };
        self.env_sq = flush_denormal(self.env_sq + (sq - self.env_sq) * c);
        let tilted_rms = flush_denormal(self.env_sq.sqrt() * self.tilt_gain);

        // Rolling peak auto-gain with slow decay & floor so quiet hiss never clamps to 1.0.
        if tilted_rms > self.peak {
            self.peak = tilted_rms;
        } else {
            self.peak = flush_denormal(
                (self.peak + (self.min_peak - self.peak) * self.peak_decay_c).max(self.min_peak),
            );
        }

        // Smooth noise-floor gate: scales cleanly to 0 on silence/hiss.
        let gate_lo = self.noise_floor * 0.5;
        let gate_hi = self.noise_floor * 1.5;
        let gate = if tilted_rms <= gate_lo {
            0.0
        } else if tilted_rms >= gate_hi {
            1.0
        } else {
            (tilted_rms - gate_lo) / (gate_hi - gate_lo).max(1e-5)
        };

        let norm_fast = ((tilted_rms / self.peak.max(self.min_peak)) * gate).clamp(0.0, 1.0);
        self.slow_ema = flush_denormal(self.slow_ema + (norm_fast - self.slow_ema) * self.slow_c);
        let onset = (norm_fast - self.slow_ema).max(0.0);
        self.output = (norm_fast * self.level_mix + onset * self.onset_gain).clamp(0.0, 1.0);
        self.output
    }

    fn reset(&mut self) {
        self.hp1.reset();
        self.hp2.reset();
        self.lp1.reset();
        self.lp2.reset();
        self.env_sq = 0.0;
        self.slow_ema = 0.0;
        self.peak = self.min_peak;
        self.output = 0.0;
    }
}

pub struct DspProcessor {
    sample_rate: f32,
    pub config: DspConfig,
    eq_l: [Biquad; 31],
    eq_r: [Biquad; 31],
    bass_l: Biquad,
    bass_r: Biquad,
    treble_l: Biquad,
    treble_r: Biquad,
    lofi_l: Biquad,
    lofi_r: Biquad,
    muffled_lp1_l: Biquad,
    muffled_lp1_r: Biquad,
    muffled_lp2_l: Biquad,
    muffled_lp2_r: Biquad,
    muffled_bass_l: Biquad,
    muffled_bass_r: Biquad,
    vinyl_lp_l: Biquad,
    vinyl_lp_r: Biquad,
    preamp_lin: f32,
    lofi_drive: f32,
    lofi_inv_tanh: f32,
    vinyl_drive: f32,
    vinyl_inv_tanh: f32,
    vinyl_rng: u64,
    vinyl_click_l: f32,
    vinyl_click_r: f32,
    vinyl_hp_l: f32,
    vinyl_hp_r: f32,
    vinyl_gate: f32,
    vinyl_gate_atk: f32,
    vinyl_gate_rel: f32,
    target_rms_cached: f32,
    track_norm_gain_cached: Option<f32>,
    reverb: StereoReverb,
    fft: Arc<dyn Fft<f32>>,
    fft_ring: [f32; 1024],
    fft_cursor: usize,
    fft_samples_since_compute: usize,
    fft_scratch: Vec<Complex<f32>>,
    fft_inplace_scratch: Vec<Complex<f32>>,
    hann: [f32; 1024],
    rms_env: f32,
    norm_gain: f32,
    track_lufs: Option<f32>,
    comp_env: f32,
    sub_band: BandTracker,
    kick_band: BandTracker,
    mid_band: BandTracker,
    high_band: BandTracker,
    rms_meter_sq: f32,
    rms_atk: f32,
    rms_rel: f32,
    /// Precomputed logarithmic FFT bin ranges `[b0..b1)` per spectrum bar (avoids 9,000 `powf()`/s).
    fft_bin_ranges: [(usize, usize); SPECTRUM_BARS],
    /// Indices of EQ bands with non-zero gain (`|gain_db| > 0.01`), skipping flat 0 dB biquads.
    active_eq_indices: [u8; 31],
    active_eq_len: usize,
    pub fft_enabled: bool,
    pub spectrum: [f32; SPECTRUM_BARS],
    /// Smoothed sub-bass (25–72 Hz) energy in `0.0..=1.0` with independent auto-gain (pre-gain/pre-FX).
    pub sub_bass_energy: f32,
    /// Smoothed kick/punch (72–185 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub kick_energy: f32,
    /// Smoothed mid/vocal (250–2000 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub mid_energy: f32,
    /// Smoothed high/hat (2500–9000 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub high_energy: f32,
    /// Smoothed broadband RMS energy in `0.0..=1.0` computed pre-gain/pre-FX.
    pub rms_energy: f32,
}

impl DspProcessor {
    pub fn new(sample_rate: u32, config: DspConfig) -> Self {
        let sr = (sample_rate.max(22050)) as f32;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(1024);
        let scratch_len = fft.get_inplace_scratch_len();
        let mut hann = [0.0_f32; 1024];
        for (i, h) in hann.iter_mut().enumerate() {
            *h = 0.5 * (1.0 - (2.0 * PI * i as f32 / 1023.0).cos());
        }
        // Independent per-band trackers with tilt compensation (~3-6 dB/oct roll-off compensation),
        // rolling peak auto-gain, noise-floor gate, and tailored onset transients:
        // - sub  (25-72 Hz):   smooth pool swell & bottom bulb glow
        // - kick (72-185 Hz):  punchy blob stretch & buoyancy lift
        // - mid  (250-2000 Hz): 30ms atk / 240ms rel + onset for vocals/snare/synths
        // - high (2500-9000 Hz): 16ms atk / 165ms rel + crisp onset for hats/claps
        let sub_band = BandTracker::new(sr, 25.0, 68.0, 0.012, 0.220, 0.65, 2.5, 0.075, 0.010, 1.00, 1.00, 0.15);
        let kick_band = BandTracker::new(sr, 72.0, 185.0, 0.005, 0.150, 0.45, 2.2, 0.09, 0.010, 1.15, 0.72, 0.55);
        let mid_band = BandTracker::new(sr, 270.0, 2000.0, 0.030, 0.240, 0.60, 2.5, 0.10, 0.014, 2.00, 0.68, 0.65);
        let high_band = BandTracker::new(sr, 2500.0, 9000.0, 0.016, 0.165, 0.45, 2.4, 0.07, 0.012, 3.80, 0.58, 0.82);

        let rms_atk = 1.0 - (-1.0 / (sr * 0.024)).exp();
        let rms_rel = 1.0 - (-1.0 / (sr * 0.220)).exp();
        let max_bin = (16_000.0 * 1024.0 / sr.max(22050.0)).clamp(64.0, 510.0);
        let mut fft_bin_ranges = [(1usize, 2usize); SPECTRUM_BARS];
        for (bar, slot) in fft_bin_ranges.iter_mut().enumerate() {
            let t0 = bar as f32 / SPECTRUM_BARS as f32;
            let t1 = (bar + 1) as f32 / SPECTRUM_BARS as f32;
            let b0 = (1.0 * max_bin.powf(t0)).floor() as usize;
            let b1 = (1.0 * max_bin.powf(t1)).ceil().max((b0 + 1) as f32) as usize;
            let b0 = b0.clamp(1, 510);
            let b1 = b1.clamp(b0 + 1, 511);
            *slot = (b0, b1);
        }

        let mut proc = Self {
            sample_rate: sr,
            config: config.clone(),
            eq_l: [Biquad::default(); 31],
            eq_r: [Biquad::default(); 31],
            bass_l: Biquad::default(),
            bass_r: Biquad::default(),
            treble_l: Biquad::default(),
            treble_r: Biquad::default(),
            lofi_l: Biquad::default(),
            lofi_r: Biquad::default(),
            muffled_lp1_l: Biquad::default(),
            muffled_lp1_r: Biquad::default(),
            muffled_lp2_l: Biquad::default(),
            muffled_lp2_r: Biquad::default(),
            muffled_bass_l: Biquad::default(),
            muffled_bass_r: Biquad::default(),
            vinyl_lp_l: Biquad::default(),
            vinyl_lp_r: Biquad::default(),
            preamp_lin: 1.0,
            lofi_drive: 1.0,
            lofi_inv_tanh: 1.0 / 1.0_f32.tanh(),
            vinyl_drive: 1.0,
            vinyl_inv_tanh: 1.0 / 1.0_f32.tanh(),
            vinyl_rng: 0x9E37_79B9_7F4A_7C15,
            vinyl_click_l: 0.0,
            vinyl_click_r: 0.0,
            vinyl_hp_l: 0.0,
            vinyl_hp_r: 0.0,
            vinyl_gate: 0.0,
            vinyl_gate_atk: 1.0 - (-1.0 / (sr * 0.008)).exp(),
            vinyl_gate_rel: 1.0 - (-1.0 / (sr * 0.180)).exp(),
            target_rms_cached: 0.2,
            track_norm_gain_cached: None,
            reverb: StereoReverb::new(sr),
            fft,
            fft_ring: [0.0; 1024],
            fft_cursor: 0,
            fft_samples_since_compute: 0,
            fft_scratch: vec![Complex::new(0.0, 0.0); 1024],
            fft_inplace_scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            hann,
            rms_env: 0.18,
            norm_gain: 1.0,
            track_lufs: None,
            comp_env: 0.0,
            sub_band,
            kick_band,
            mid_band,
            high_band,
            rms_meter_sq: 0.0,
            rms_atk,
            rms_rel,
            fft_bin_ranges,
            active_eq_indices: [0u8; 31],
            active_eq_len: 0,
            fft_enabled: true,
            spectrum: [0.0; SPECTRUM_BARS],
            sub_bass_energy: 0.0,
            kick_energy: 0.0,
            mid_energy: 0.0,
            high_energy: 0.0,
            rms_energy: 0.0,
        };
        proc.apply_config(config);
        proc
    }

    fn refresh_norm_cache(&mut self) {
        let target_lufs = finite_clamp(self.config.target_lufs, -14.0, -23.0, -9.0);
        self.target_rms_cached = 10.0_f32
            .powf((target_lufs + 0.691) / 20.0)
            .clamp(0.06, 0.35);
        self.track_norm_gain_cached = self.track_lufs.map(|track_lufs| {
            let delta_db = (target_lufs - track_lufs).clamp(-12.0, 12.0);
            10.0_f32.powf(delta_db / 20.0)
        });
    }

    pub fn apply_config(&mut self, cfg: DspConfig) {
        self.config = cfg;
        let preamp = finite_clamp(self.config.preamp_db, 0.0, -12.0, 12.0);
        let headroom = finite_clamp(self.config.headroom_db(), 0.0, 0.0, 24.0);
        self.preamp_lin = 10.0_f32.powf((preamp - headroom) / 20.0);
        let sr = self.sample_rate as f64;
        self.active_eq_len = 0;
        for (i, &center) in self.config.eq_centers.iter().enumerate() {
            let freq = finite_clamp(center, 1000.0, 20.0, (self.sample_rate * 0.45).min(20000.0));
            let q = finite_clamp(self.config.eq_q[i], 1.0, 0.3, 8.0);
            let g = if self.config.eq_enabled {
                finite_clamp(self.config.eq_gains_db[i], 0.0, -12.0, 12.0)
            } else {
                0.0
            };
            self.eq_l[i].set_peaking(sr, freq as f64, q as f64, g as f64);
            self.eq_r[i].set_peaking(sr, freq as f64, q as f64, g as f64);
            if g.abs() > 0.01 {
                self.active_eq_indices[self.active_eq_len] = i as u8;
                self.active_eq_len += 1;
            }
        }
        self.config.extra_count = self.config.extra_count.min(21);
        for (i, &[hz, gain, q]) in self
            .config
            .extra_eq
            .iter()
            .take(self.config.extra_count)
            .enumerate()
        {
            let hz = finite_clamp(hz, 1000.0, 20.0, (self.sample_rate * 0.45).min(20000.0));
            let safe_q = finite_clamp(q, 1.0, 0.3, 8.0);
            let safe_gain = if self.config.eq_enabled {
                finite_clamp(gain, 0.0, -12.0, 12.0)
            } else {
                0.0
            };
            for filter in [&mut self.eq_l[10 + i], &mut self.eq_r[10 + i]] {
                filter.set_peaking(sr, hz as f64, safe_q as f64, safe_gain as f64);
            }
            if safe_gain.abs() > 0.01 {
                self.active_eq_indices[self.active_eq_len] = (10 + i) as u8;
                self.active_eq_len += 1;
            }
        }
        let bass = finite_clamp(self.config.bass_boost_db, 0.0, 0.0, 12.0);
        self.bass_l.set_low_shelf(sr, 78.0, bass as f64);
        self.bass_r.set_low_shelf(sr, 78.0, bass as f64);

        let treble = finite_clamp(self.config.treble_boost_db, 0.0, -6.0, 10.0);
        self.treble_l.set_high_shelf(sr, 8500.0, treble as f64);
        self.treble_r.set_high_shelf(sr, 8500.0, treble as f64);

        let lofi = finite_clamp(self.config.lofi_warmth, 0.0, 0.0, 1.0);
        self.lofi_drive = 1.0 + lofi * 0.55;
        self.lofi_inv_tanh = 1.0 / self.lofi_drive.tanh().max(1e-4);
        if lofi > 0.02 {
            // Smooth analog roll-off from 14 kHz down to 2.2 kHz
            let cutoff = 14_000.0 * (2200.0_f32 / 14_000.0).powf(lofi);
            self.lofi_l.set_low_pass(sr, cutoff as f64);
            self.lofi_r.set_low_pass(sr, cutoff as f64);
        }
        let muffled = finite_clamp(self.config.muffled_amount, 0.0, 0.0, 1.0);
        if muffled > 0.005 {
            // Resonant 4th-order low-pass: sweeps logarithmically from 18 kHz down to ~540 Hz.
            let cutoff = (18_000.0 * (540.0_f32 / 18_000.0).powf(muffled)) as f64;
            let q = 0.72 + (muffled as f64) * 0.22;
            self.muffled_lp1_l.set_low_pass_wide(sr, cutoff, q);
            self.muffled_lp1_r.set_low_pass_wide(sr, cutoff, q);
            self.muffled_lp2_l.set_low_pass_wide(sr, cutoff, 0.68);
            self.muffled_lp2_r.set_low_pass_wide(sr, cutoff, 0.68);
            let mid_bass_db = (muffled * 5.2) as f64;
            self.muffled_bass_l.set_peaking(sr, 112.0, 1.15, mid_bass_db);
            self.muffled_bass_r.set_peaking(sr, 112.0, 1.15, mid_bass_db);
        }
        let vinyl = finite_clamp(self.config.vinyl_amount, 0.0, 0.0, 1.0);
        self.vinyl_drive = 1.0 + vinyl * 0.85;
        self.vinyl_inv_tanh = 1.0 / self.vinyl_drive.tanh().max(1e-4);
        if vinyl > 0.005 {
            // Delicate high-frequency warmth roll-off: 13 kHz down to 11 kHz.
            let cutoff = (13_000.0 - vinyl * 2_000.0) as f64;
            self.vinyl_lp_l.set_low_pass_wide(sr, cutoff, std::f64::consts::FRAC_1_SQRT_2);
            self.vinyl_lp_r.set_low_pass_wide(sr, cutoff, std::f64::consts::FRAC_1_SQRT_2);
        }
        if !self.config.reverb_enabled && muffled <= 0.005 {
            self.reverb.clear();
        }
        self.refresh_norm_cache();
    }

    pub fn set_track_loudness(&mut self, lufs: Option<f32>) {
        let next = lufs.filter(|v| v.is_finite() && *v > -65.0 && *v <= 3.0);
        if self.track_lufs != next {
            self.track_lufs = next;
            self.refresh_norm_cache();
        }
    }

    pub fn reset_state(&mut self) {
        for b in &mut self.eq_l {
            b.reset();
        }
        for b in &mut self.eq_r {
            b.reset();
        }
        self.bass_l.reset();
        self.bass_r.reset();
        self.treble_l.reset();
        self.treble_r.reset();
        self.lofi_l.reset();
        self.lofi_r.reset();
        self.muffled_lp1_l.reset();
        self.muffled_lp1_r.reset();
        self.muffled_lp2_l.reset();
        self.muffled_lp2_r.reset();
        self.muffled_bass_l.reset();
        self.muffled_bass_r.reset();
        self.vinyl_lp_l.reset();
        self.vinyl_lp_r.reset();
        self.vinyl_click_l = 0.0;
        self.vinyl_click_r = 0.0;
        self.vinyl_hp_l = 0.0;
        self.vinyl_hp_r = 0.0;
        self.vinyl_gate = 0.0;
        self.reverb.clear();
        self.comp_env = 0.0;
        self.rms_env = 0.18;
        self.norm_gain = 1.0;
        self.sub_band.reset();
        self.kick_band.reset();
        self.mid_band.reset();
        self.high_band.reset();
        self.rms_meter_sq = 0.0;
        self.fft_ring.fill(0.0);
        self.fft_cursor = 0;
        self.fft_samples_since_compute = 0;
        self.spectrum.fill(0.0);
        self.sub_bass_energy = 0.0;
        self.kick_energy = 0.0;
        self.mid_energy = 0.0;
        self.high_energy = 0.0;
        self.rms_energy = 0.0;
    }

    /// Обрабатывает один стерео-фрейм, возвращает `(L, R)` в `[-1.0, 1.0]`.
    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        self.process_with_gain(l, r, 1.0)
    }

    pub(crate) fn process_with_gain(&mut self, mut l: f32, mut r: f32, gain: f32) -> (f32, f32) {
        l = flush_denormal(l);
        r = flush_denormal(r);
        // Pre-gain, pre-FX audio feature extraction so visualizers (lava lamp, ambient canvas)
        // track real sub-bass, vocal mids, and RMS regardless of volume slider or DSP/FX toggles.
        if self.fft_enabled {
            let mono_raw = 0.5 * (l + r);
            self.sub_bass_energy = self.sub_band.process(mono_raw);
            self.kick_energy = self.kick_band.process(mono_raw);
            self.mid_energy = self.mid_band.process(mono_raw);
            self.high_energy = self.high_band.process(mono_raw);

            let rms_sq = flush_denormal(mono_raw * mono_raw);
            let rms_c = if rms_sq > self.rms_meter_sq {
                self.rms_atk
            } else {
                self.rms_rel
            };
            self.rms_meter_sq = flush_denormal(self.rms_meter_sq + (rms_sq - self.rms_meter_sq) * rms_c);
            self.rms_energy = (self.rms_meter_sq.sqrt() * 2.8).clamp(0.0, 1.0);

            self.fft_ring[self.fft_cursor] = mono_raw;
            self.fft_cursor = (self.fft_cursor + 1) & 1023;
            self.fft_samples_since_compute += 1;
            if self.fft_samples_since_compute >= 1024 {
                self.fft_samples_since_compute = 0;
                self.compute_fft_bars();
            }
        }
        let gain = finite_clamp(gain, 0.0, 0.0, 4.0);
        if (self.preamp_lin - 1.0).abs() > 0.005 {
            l *= self.preamp_lin;
            r *= self.preamp_lin;
        }
        if self.config.eq_enabled && self.active_eq_len > 0 {
            for &band in &self.active_eq_indices[..self.active_eq_len] {
                let i = band as usize;
                l = self.eq_l[i].process(l);
                r = self.eq_r[i].process(r);
            }
        }
        if self.config.bass_boost_db.is_finite() && self.config.bass_boost_db > 0.05 {
            l = self.bass_l.process(l);
            r = self.bass_r.process(r);
        }
        if self.config.treble_boost_db.is_finite() && self.config.treble_boost_db.abs() > 0.05 {
            l = self.treble_l.process(l);
            r = self.treble_r.process(r);
        }
        if self.config.lofi_warmth.is_finite() && self.config.lofi_warmth > 0.02 {
            l = self.lofi_l.process(l);
            r = self.lofi_r.process(r);
            l = (l * self.lofi_drive).tanh() * self.lofi_inv_tanh;
            r = (r * self.lofi_drive).tanh() * self.lofi_inv_tanh;
        }
        let muffled = finite_clamp(self.config.muffled_amount, 0.0, 0.0, 1.0);
        if muffled > 0.005 {
            l = self.muffled_bass_l.process(l);
            r = self.muffled_bass_r.process(r);
            l = self.muffled_lp2_l.process(self.muffled_lp1_l.process(l));
            r = self.muffled_lp2_r.process(self.muffled_lp1_r.process(r));
        }
        let vinyl = finite_clamp(self.config.vinyl_amount, 0.0, 0.0, 1.0);
        if vinyl > 0.005 {
            let input_active = l.abs().max(r.abs()) > 1e-4;
            let target_gate = if input_active { 1.0_f32 } else { 0.0_f32 };
            let g_coeff = if target_gate > self.vinyl_gate {
                self.vinyl_gate_atk
            } else {
                self.vinyl_gate_rel
            };
            self.vinyl_gate = flush_denormal(self.vinyl_gate + (target_gate - self.vinyl_gate) * g_coeff);

            l = self.vinyl_lp_l.process(l);
            r = self.vinyl_lp_r.process(r);
            l = (l * self.vinyl_drive).tanh() * self.vinyl_inv_tanh;
            r = (r * self.vinyl_drive).tanh() * self.vinyl_inv_tanh;

            if self.vinyl_gate > 0.002 {
                // Zero-alloc xorshift64 procedural crackle + surface dust.
                let mut x = self.vinyl_rng;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.vinyl_rng = x;
                let u0 = ((x & 0x00FF_FFFF) as f32) * (1.0 / 16_777_216.0);
                let u1 = (((x >> 24) & 0x00FF_FFFF) as f32) * (1.0 / 16_777_216.0);
                let u2 = (((x >> 48) & 0xFFFF) as f32) * (1.0 / 65_536.0);

                // Subtle continuous vinyl hiss/floor filtered through 1-pole high-pass.
                let raw_n = (u0 - 0.5) * 0.0032 * vinyl;
                let hiss = raw_n - self.vinyl_hp_l;
                self.vinyl_hp_l = flush_denormal(self.vinyl_hp_l * 0.88 + raw_n * 0.12);

                // Sparse dust pops and micro-ticks (rate scales gently with vinyl amount).
                let pop_thresh = 0.00018 + 0.00062 * vinyl;
                if u1 < pop_thresh {
                    let amp = (0.012 + 0.048 * u2 * u2) * vinyl;
                    let sign = if (x & 1) == 0 { 1.0 } else { -1.0 };
                    self.vinyl_click_l += amp * sign;
                    self.vinyl_click_r += amp * sign * (0.65 + 0.55 * u0);
                } else if u1 < pop_thresh * 4.0 {
                    let micro = (0.004 + 0.010 * u2) * vinyl;
                    if (x & 2) == 0 {
                        self.vinyl_click_l += micro;
                    } else {
                        self.vinyl_click_r -= micro;
                    }
                }
                self.vinyl_click_l = flush_denormal(self.vinyl_click_l * 0.72);
                self.vinyl_click_r = flush_denormal(self.vinyl_click_r * 0.72);
                let dust_r = (u0 - 0.5) * 0.0028 * vinyl - self.vinyl_hp_r;
                self.vinyl_hp_r = flush_denormal(self.vinyl_hp_r * 0.88 + ((u0 - 0.5) * 0.0028 * vinyl) * 0.12);

                l += (hiss + self.vinyl_click_l) * self.vinyl_gate;
                r += (dust_r + self.vinyl_click_r) * self.vinyl_gate;
            }
        }
        if self.config.mono_mode {
            let m = 0.5 * (l + r);
            l = m;
            r = m;
        } else if self.config.stereo_width.is_finite() && (self.config.stereo_width - 1.0).abs() > 0.01 {
            let w = finite_clamp(self.config.stereo_width, 1.0, 0.0, 2.0);
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * w;
            l = mid + side;
            r = mid - side;
        }
        if self.config.balance.is_finite() && self.config.balance.abs() > 0.01 {
            let b = finite_clamp(self.config.balance, 0.0, -1.0, 1.0);
            if b > 0.0 {
                l *= 1.0 - b;
            } else {
                r *= 1.0 + b;
            }
        }
        if self.config.reverb_enabled
            && self.config.reverb_wet.is_finite()
            && self.config.reverb_wet > 0.005
        {
            let eff_damp = if muffled > 0.005 {
                self.config.reverb_damp.max(0.70)
            } else {
                self.config.reverb_damp
            };
            let (rl, rr) = self.reverb.process(
                l,
                r,
                self.config.reverb_room,
                eff_damp,
                self.config.reverb_wet,
            );
            l = rl;
            r = rr;
        } else if muffled > 0.005 {
            // Subtle dark room ambience included in the "Behind the wall" effect.
            let (rl, rr) = self.reverb.process(l, r, 0.56, 0.80, muffled * 0.20);
            l = rl;
            r = rr;
        }
        if self.config.compressor_enabled {
            let peak = flush_denormal(l.abs().max(r.abs()));
            let coeff = if peak > self.comp_env { 0.015 } else { 0.0005 };
            self.comp_env = flush_denormal(self.comp_env + (peak - self.comp_env) * coeff);
            let thresh = 0.45_f32;
            if self.comp_env > thresh {
                let over = self.comp_env / thresh;
                let gain = over.powf(-0.55) * 1.15;
                l *= gain;
                r *= gain;
            } else {
                l *= 1.15;
                r *= 1.15;
            }
        }

        // EBU R128 / ReplayGain Loudness Normalization (exact integrated LUFS gain when known,
        // seamlessly falling back to target-calibrated smooth RMS leveling while streaming initial frames).
        if self.config.normalize_loudness {
            let desired = if let Some(cached_gain) = self.track_norm_gain_cached {
                cached_gain
            } else {
                let energy = flush_denormal(0.5 * (l * l + r * r));
                self.rms_env = flush_denormal(self.rms_env * 0.9994 + energy * 0.0006);
                let rms = self.rms_env.sqrt().max(0.015);
                (self.target_rms_cached / rms).clamp(0.45, 2.25)
            };
            // Smooth attack/release to prevent pops or pumping on track switches
            self.norm_gain = finite_clamp(self.norm_gain * 0.9992 + desired * 0.0008, 1.0, 0.1, 4.0);
            l *= self.norm_gain;
            r *= self.norm_gain;
        } else if (self.norm_gain - 1.0).abs() > 1e-4 {
            self.norm_gain = finite_clamp(self.norm_gain * 0.998 + 0.002, 1.0, 0.1, 4.0);
        } else {
            self.norm_gain = 1.0;
        }

        // Мягкий сатуратор/лимитер, исключающий цифровой клиппинг при высоком Bass Boost
        l = soft_limit(l * gain);
        r = soft_limit(r * gain);

        (l, r)
    }

    fn compute_fft_bars(&mut self) {
        for i in 0..1024 {
            let sample = self.fft_ring[(self.fft_cursor + i) & 1023] * self.hann[i];
            self.fft_scratch[i] = Complex::new(sample, 0.0);
        }
        // Zero-allocation real-time FFT using pre-allocated scratch buffer.
        self.fft
            .process_with_scratch(&mut self.fft_scratch, &mut self.fft_inplace_scratch);

        // Precomputed logarithmic bin ranges 1..512 across SPECTRUM_BARS (zero per-frame `powf`).
        for bar in 0..SPECTRUM_BARS {
            let (b0, b1) = self.fft_bin_ranges[bar];

            let mut mag_sq = 0.0_f32;
            for &c in &self.fft_scratch[b0..b1] {
                let m2 = c.re * c.re + c.im * c.im;
                if m2 > mag_sq {
                    mag_sq = m2;
                }
            }
            let mag = mag_sq.sqrt() * (1.0 / 128.0);
            // Логарифмическое отображение с приятной динамикой
            let norm = (mag.mul_add(6.5, 1.0).ln() / 2.6).clamp(0.0, 1.0);
            let prev = self.spectrum[bar];
            // Быстрая атака, плавный спад
            self.spectrum[bar] = if norm > prev {
                prev * 0.35 + norm * 0.65
            } else {
                prev * 0.78 + norm * 0.22
            };
        }
    }
}

#[inline(always)]
fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x.abs() <= 0.85 {
        x
    } else {
        let s = x.signum();
        let excess = (x.abs() - 0.85) / 0.15;
        s * (0.85 + 0.145 * excess.tanh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apo_and_extended_eq() {
        let mut cfg = DspConfig::default();
        cfg.set_band_count(31);
        cfg.extra_eq[20][1]=12.0;
        let mut dsp = DspProcessor::new(48000,cfg.clone());
        for i in 0..4096 {
            let v = (i as f32 * 0.01).sin()*3.0;
            assert!(dsp.process_with_gain(v,v,0.8).0.abs() <= 1.0);
        }
        assert!(cfg.import_apo("Filter 1: ON PK Fc NaN Hz Gain 2 dB Q 1").is_err());
        assert_eq!(cfg.extra_count,21);
        cfg.import_apo("Preamp: -4 dB\nFilter 1: ON PK Fc 80 Hz Gain 3 dB Q 1").unwrap();
        assert_eq!(cfg.extra_count,0);
        assert_eq!(cfg.eq_gains_db[0],3.0);
    }

    #[test]
    fn volume_precedes_final_limiter() {
        let mut dsp = DspProcessor::new(48000, DspConfig::default());
        let (l,r) = dsp.process_with_gain(2.0,-2.0,0.25);
        assert!((l-0.5).abs()<0.001 && (r+0.5).abs()<0.001);
        assert_eq!(dsp.process_with_gain(5.0, 5.0, 0.0), (0.0,0.0));
    }

    #[test]
    fn dsp_slowed_reverb_and_bass_boost_stay_bounded_and_populate_fft() {
        let mut cfg = DspConfig::from_preset(DspPreset::SlowedReverb);
        cfg.bass_boost_db = 10.0;
        let mut proc = DspProcessor::new(44100, cfg);

        let mut max_abs = 0.0_f32;
        for n in 0..4096 {
            let s = (2.0 * PI * 440.0 * n as f32 / 44100.0).sin() * 0.9;
            let (l, r) = proc.process_frame(s, s);
            assert!(l.is_finite() && r.is_finite());
            max_abs = max_abs.max(l.abs()).max(r.abs());
        }
        assert!(max_abs <= 1.0, "soft limiter must prevent clipping");
        assert!(
            proc.spectrum.iter().any(|&v| v > 0.05),
            "FFT spectrum should detect 440Hz tone"
        );
    }

    #[test]
    fn ebu_r128_loudness_analyzer_measures_tones_and_orders_levels() {
        let sr = 48_000u32;
        let frames = sr as usize * 2; // 2 seconds

        let mut quiet_pcm = Vec::with_capacity(frames * 2);
        let mut loud_pcm = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let s = (2.0 * PI * 1000.0 * n as f32 / sr as f32).sin();
            quiet_pcm.push(s * 0.1);
            quiet_pcm.push(s * 0.1);
            loud_pcm.push(s * 0.5);
            loud_pcm.push(s * 0.5);
        }

        let mut a_quiet = LoudnessAnalyzer::new(sr);
        a_quiet.feed_stereo_interleaved(&quiet_pcm);
        let lufs_quiet = a_quiet.integrated_lufs().expect("quiet tone LUFS");

        let mut a_loud = LoudnessAnalyzer::new(sr);
        a_loud.feed_stereo_interleaved(&loud_pcm);
        let lufs_loud = a_loud.integrated_lufs().expect("loud tone LUFS");

        // 5x amplitude = +13.98 dB difference
        let diff = lufs_loud - lufs_quiet;
        assert!(
            (diff - 13.98).abs() < 0.8,
            "expected ~14 LU difference, got {diff:.2} ({lufs_quiet:.2} vs {lufs_loud:.2})"
        );
        assert!(a_loud.true_peak_db() > a_quiet.true_peak_db());

        // Silence yields None
        let mut a_silent = LoudnessAnalyzer::new(sr);
        a_silent.feed_stereo_interleaved(&vec![0.0f32; frames * 2]);
        assert!(a_silent.integrated_lufs().is_none());
    }

    #[test]
    fn dsp_loudness_normalization_converges_to_target_lufs() {
        let cfg = DspConfig {
            normalize_loudness: true,
            target_lufs: -14.0,
            ..Default::default()
        };
        let mut proc = DspProcessor::new(48_000, cfg);
        // Track measured at -8 LUFS -> needs -6 dB (~0.501x gain)
        proc.set_track_loudness(Some(-8.0));
        for _ in 0..12_000 {
            let _ = proc.process_frame(0.5, 0.5);
        }
        assert!(
            (proc.norm_gain - 0.501).abs() < 0.05,
            "expected ~0.50 gain for -6dB attenuation, got {}",
            proc.norm_gain
        );
    }

    #[test]
    fn dsp_fx_active_and_presets_match_spec() {
        let flat = DspConfig::from_preset(DspPreset::Flat);
        assert_eq!(flat.speed, 1.0);
        assert!(!flat.preserve_pitch);
        assert!(!flat.reverb_enabled);
        assert_eq!(flat.reverb_wet, 0.0);
        assert!(!flat.is_fx_active());

        let slowed = DspConfig::from_preset(DspPreset::SlowedReverb);
        assert!((slowed.speed - 0.85).abs() < 1e-6);
        assert!(!slowed.preserve_pitch);
        assert!(slowed.reverb_enabled);
        assert!((slowed.reverb_wet - 0.35).abs() < 1e-6);
        assert!((slowed.reverb_room - 0.84).abs() < 1e-6);
        assert!((slowed.reverb_damp - 0.48).abs() < 1e-6);
        assert!(slowed.is_fx_active());

        let nc = DspConfig::from_preset(DspPreset::Nightcore);
        assert!((nc.speed - 1.25).abs() < 1e-6);
        assert!(!nc.preserve_pitch);
        assert!(!nc.reverb_enabled);
        assert_eq!(nc.reverb_wet, 0.0);
        assert!(nc.is_fx_active());

        // Speed alone triggers is_fx_active
        let mut speed_only = DspConfig::from_preset(DspPreset::Flat);
        speed_only.speed = 0.98;
        assert!(speed_only.is_fx_active());
        speed_only.speed = 1.005;
        assert!(!speed_only.is_fx_active());

        // Reverb alone triggers is_fx_active only when enabled and wet > 0.005
        let mut rev_only = DspConfig::from_preset(DspPreset::Flat);
        rev_only.reverb_enabled = true;
        rev_only.reverb_wet = 0.005;
        assert!(!rev_only.is_fx_active());
        rev_only.reverb_wet = 0.02;
        assert!(rev_only.is_fx_active());

        // Backward compatibility: older JSON without `preserve_pitch` deserializes cleanly as false
        let legacy_json = r#"{"speed":0.85,"reverb_enabled":true,"reverb_wet":0.35}"#;
        let parsed: DspConfig = serde_json::from_str(legacy_json).expect("legacy DspConfig JSON");
        assert!(!parsed.preserve_pitch);
        assert!((parsed.speed - 0.85).abs() < 1e-6);
    }

    #[test]
    fn freeverb_stability_stereo_spread_wet_balance_and_clear() {
        for sr in [44_100.0_f32, 48_000.0_f32] {
            for room in [0.15_f32, 0.55, 0.84, 0.96] {
                let mut rev = StereoReverb::new(sr);
                let mut max_abs = 0.0_f32;
                let mut energy_l = 0.0_f64;
                let mut energy_r = 0.0_f64;
                let mut diff_energy = 0.0_f64;
                for n in 0..16_384 {
                    let s = if n < 4096 {
                        (2.0 * PI * 440.0 * n as f32 / sr).sin() * 0.5
                    } else {
                        0.0
                    };
                    let (l, r) = rev.process(s, s, room, 0.45, 1.0);
                    assert!(l.is_finite() && r.is_finite(), "non-finite reverb at sr={sr}, room={room}");
                    max_abs = max_abs.max(l.abs()).max(r.abs());
                    energy_l += (l as f64) * (l as f64);
                    energy_r += (r as f64) * (r as f64);
                    diff_energy += ((l - r) as f64) * ((l - r) as f64);
                }
                assert!(max_abs < 1.25, "reverb peak out of bounds: {max_abs} (sr={sr}, room={room})");
                assert!(energy_l > 0.5 && energy_r > 0.5, "100% wet reverb should produce lush tail (sr={sr}, room={room}, e={energy_l:.2})");
                assert!(diff_energy > 0.05, "stereo delay spread must decorrelate L/R (sr={sr}, room={room})");

                // clear() must zero all internal delay lines so zero input yields exact silence.
                rev.clear();
                for _ in 0..2048 {
                    let (l, r) = rev.process(0.0, 0.0, room, 0.45, 1.0);
                    assert_eq!(l, 0.0);
                    assert_eq!(r, 0.0);
                }
            }
        }
    }

    #[test]
    fn wsola_stretcher_preserves_bounds_smoothness_and_pitch() {
        let sr = 48_000u32;
        let total_frames = sr as usize * 3;
        let freq = 440.0_f64;
        let src: Vec<f32> = (0..total_frames)
            .map(|n| (2.0 * std::f64::consts::PI * freq * n as f64 / sr as f64).sin() as f32 * 0.6)
            .collect();

        let read_stereo = |pos: f64| -> Option<(f32, f32)> {
            let idx = pos.floor() as isize;
            if idx < 0 || idx as usize >= total_frames {
                return None;
            }
            let i = idx as usize;
            let f = (pos - idx as f64) as f32;
            let s1 = src[i];
            let s2 = src[(i + 1).min(total_frames - 1)];
            let v = s1 + (s2 - s1) * f;
            Some((v, v))
        };
        let read_mono = |idx: usize| -> Option<f32> { src.get(idx).copied() };

        for speed in [0.5_f64, 0.85, 1.25, 1.5] {
            let mut wsola = WsolaStretcher::new(sr);
            let mut pos = 0.0_f64;
            let mut prev = 0.0_f32;
            let mut max_abs = 0.0_f32;
            let mut max_delta = 0.0_f32;
            let mut zero_crossings = 0usize;
            let out_frames = 36_000usize; // 0.75s output

            for n in 0..out_frames {
                let (l, r) = wsola
                    .process_frame(pos, 1.0, total_frames, read_stereo, read_mono)
                    .expect("WSOLA frame");
                assert!(l.is_finite() && r.is_finite());
                assert!((l - r).abs() < 1e-5);
                max_abs = max_abs.max(l.abs());
                if n > 0 {
                    max_delta = max_delta.max((l - prev).abs());
                    if prev <= 0.0 && l > 0.0 {
                        zero_crossings += 1;
                    }
                }
                prev = l;
                pos += speed;
            }

            // Expected rising zero-crossings for 440 Hz over 0.75s = 330 regardless of speed!
            let est_hz = zero_crossings as f64 / (out_frames as f64 / sr as f64);
            assert!(
                (est_hz - freq).abs() < 18.0,
                "speed={speed}: expected pitch ~{freq} Hz, got {est_hz:.1} Hz"
            );
            assert!(max_abs <= 0.75, "speed={speed}: unexpected peak {max_abs}");
            // Max sample-to-sample derivative of 0.6 * sin(2*pi*440*t) at 48 kHz is ~0.0346.
            assert!(
                max_delta < 0.09,
                "speed={speed}: detected click/discontinuity (max_delta={max_delta:.4})"
            );
        }

        // Verify reset() cleanly restores phase and accepts a new seek position.
        let mut wsola = WsolaStretcher::new(sr);
        let _ = wsola.process_frame(1000.0, 1.0, total_frames, read_stereo, read_mono);
        wsola.reset();
        let (l, r) = wsola
            .process_frame(0.0, 1.0, total_frames, read_stereo, read_mono)
            .expect("frame after reset");
        assert!(l.abs() < 1e-5 && r.abs() < 1e-5, "seek to 0 must start at exact src[0]");
    }
}


#[test]
fn headroom_compensates_stacked_bass_and_eq() {
    let mut cfg = DspConfig::default();
    assert_eq!(cfg.headroom_db(), 0.0);
    cfg.eq_enabled = true;
    cfg.eq_gains_db[0] = 3.0;
    assert_eq!(cfg.headroom_db(), 0.0, "small boosts <= 3 dB should not quiet the mix");
    cfg.eq_gains_db[0] = 6.0;
    cfg.bass_boost_db = 8.0;
    assert!((cfg.headroom_db() - 5.5).abs() < 1e-4);
    cfg.eq_gains_db[0] = 12.0;
    cfg.bass_boost_db = 12.0;
    assert_eq!(cfg.headroom_db(), 6.0, "headroom attenuation should cap at 6 dB");
    cfg.auto_headroom = false;
    assert_eq!(cfg.headroom_db(), 0.0);
}

#[test]
fn eq_curve_is_smooth_and_accurate_at_low_and_high_frequencies() {
    for sr in [44_100.0_f32, 48_000.0_f32] {
        // Test each key band individually at +12 dB and -12 dB
        for (idx, hz) in [(0, 31.0), (1, 62.0), (2, 125.0), (4, 500.0), (5, 1000.0), (9, 16000.0)] {
            for target_db in [12.0_f32, -12.0_f32] {
                let mut cfg = DspConfig {
                    eq_enabled: true,
                    ..Default::default()
                };
                cfg.eq_gains_db[idx] = target_db;
                let got = cfg.frequency_response_db(sr, hz);
                assert!(
                    (got - target_db).abs() < 0.15,
                    "sr={sr} hz={hz} target={target_db} dB got={got:.4} dB"
                );
            }
        }

        // Verify a +12 dB boost at 31 Hz NEVER drops negative / crashes to -12 dB below 300 Hz
        let mut cfg = DspConfig {
            eq_enabled: true,
            ..Default::default()
        };
        cfg.eq_gains_db[0] = 12.0;
        let mut prev_db = f32::INFINITY;
        for f in [31.0, 35.0, 40.0, 50.0, 62.0, 80.0, 100.0, 125.0, 180.0, 250.0, 300.0] {
            let db = cfg.frequency_response_db(sr, f);
            assert!(
                db > 0.0,
                "sr={sr} f={f} Hz unexpectedly dropped to {db:.4} dB on +12 dB 31 Hz boost"
            );
            assert!(
                db <= prev_db + 1e-3,
                "sr={sr} f={f} Hz non-monotonic spike: {db:.4} > {prev_db:.4}"
            );
            prev_db = db;
        }
    }

    // Verify real f64 biquad audio processing boosts a 31 Hz sine wave cleanly (~+12 dB)
    let mut cfg = DspConfig {
        eq_enabled: true,
        auto_headroom: false,
        ..Default::default()
    };
    cfg.eq_gains_db[0] = 12.0;
    let mut proc = DspProcessor::new(48_000, cfg);
    let mut rms_acc = 0.0_f64;
    let total = 24_000usize;
    let skip = 12_000usize;
    for n in 0..total {
        let s = (2.0 * PI * 31.0 * n as f32 / 48_000.0).sin() * 0.1;
        let (l, r) = proc.process_frame(s, s);
        assert!(l.is_finite() && r.is_finite());
        if n >= skip {
            rms_acc += (l as f64) * (l as f64);
        }
    }
    let out_rms = (rms_acc / (total - skip) as f64).sqrt();
    let in_rms = 0.1_f64 / 2.0_f64.sqrt();
    let gain_db = 20.0 * (out_rms / in_rms).log10();
    assert!(
        (gain_db - 12.0).abs() < 0.5,
        "expected ~+12 dB audio boost at 31 Hz, got {gain_db:.2} dB"
    );
}

#[test]
fn balanced_presets_keep_headroom_reasonable_and_avoid_muddy_double_stacking() {
    let presets = [
        DspPreset::BassBoost,
        DspPreset::UltraBass,
        DspPreset::PhonkHard,
        DspPreset::Electronic,
        DspPreset::VocalClarity,
        DspPreset::LoFiWarm,
        DspPreset::ClubHall,
        DspPreset::NightDrive,
    ];
    for p in presets {
        let cfg = DspConfig::from_preset(p);
        assert!(cfg.eq_enabled, "{p:?} should enable EQ");
        assert!(
            cfg.bass_boost_db <= 1.5,
            "{p:?} should not double-stack heavy low shelf ({} dB)",
            cfg.bass_boost_db
        );
        assert!(
            cfg.treble_boost_db <= 1.0,
            "{p:?} should not double-stack heavy high shelf ({} dB)",
            cfg.treble_boost_db
        );
        let hr = cfg.headroom_db();
        assert!(
            (0.0..=3.5).contains(&hr),
            "{p:?} headroom {hr:.2} dB should stay moderate"
        );
    }
    let bass = DspConfig::from_preset(DspPreset::BassBoost);
    assert!(bass.eq_gains_db[0] >= 4.0 && bass.eq_gains_db[3] < 0.0);
    let vocal = DspConfig::from_preset(DspPreset::VocalClarity);
    assert!(vocal.eq_gains_db[0] < 0.0 && vocal.eq_gains_db[6] >= 3.0);
    let lofi = DspConfig::from_preset(DspPreset::LoFiWarm);
    assert!(lofi.eq_gains_db[9] <= -5.0 && lofi.eq_gains_db[1] > 0.0);
}

#[test]
fn sub_bass_energy_tracks_40_to_80_hz_and_rejects_mids() {
    let sr = 48_000u32;
    let mut dsp_sub = DspProcessor::new(sr, DspConfig::default());
    let mut dsp_mid = DspProcessor::new(sr, DspConfig::default());
    for n in 0..12_000 {
        let t = n as f32 / sr as f32;
        let sub = (2.0 * PI * 60.0 * t).sin() * 0.5;
        let mid = (2.0 * PI * 1000.0 * t).sin() * 0.5;
        let _ = dsp_sub.process_frame(sub, sub);
        let _ = dsp_mid.process_frame(mid, mid);
    }
    assert!(
        dsp_sub.sub_bass_energy > 0.45 && dsp_sub.sub_bass_energy <= 1.0,
        "60 Hz sub-bass should energize sub_bass_energy, got {}",
        dsp_sub.sub_bass_energy
    );
    assert!(
        dsp_mid.sub_bass_energy < 0.05,
        "1 kHz mid tone should not trigger sub_bass_energy, got {}",
        dsp_mid.sub_bass_energy
    );
    assert!(
        dsp_mid.mid_energy > 0.45 && dsp_mid.mid_energy <= 1.0,
        "1 kHz mid tone should energize mid_energy, got {}",
        dsp_mid.mid_energy
    );
    assert!(
        dsp_sub.rms_energy > 0.45 && dsp_mid.rms_energy > 0.45,
        "both tones should energize rms_energy: sub={}, mid={}",
        dsp_sub.rms_energy,
        dsp_mid.rms_energy
    );
    // Pre-gain verification: gain=0.05 must still report honest audio energy.
    let mut dsp_quiet = DspProcessor::new(sr, DspConfig::default());
    for n in 0..12_000 {
        let t = n as f32 / sr as f32;
        let sub = (2.0 * PI * 60.0 * t).sin() * 0.5;
        let _ = dsp_quiet.process_with_gain(sub, sub, 0.05);
    }
    assert!(
        dsp_sub.sub_bass_energy > 0.45 && dsp_sub.rms_energy > 0.45,
        "low output gain must not suppress audio feature extraction: bass={}, rms={}",
        dsp_sub.sub_bass_energy,
        dsp_sub.rms_energy
    );
    let _ = dsp_quiet;
    dsp_sub.reset_state();
    assert_eq!(dsp_sub.sub_bass_energy, 0.0);
    assert_eq!(dsp_sub.kick_energy, 0.0);
    assert_eq!(dsp_sub.mid_energy, 0.0);
    assert_eq!(dsp_sub.high_energy, 0.0);
    assert_eq!(dsp_sub.rms_energy, 0.0);
}

#[test]
fn four_band_auto_gain_isolates_sub_kick_mid_high_and_gates_noise() {
    let sr = 48_000u32;
    // Test realistic declining amplitudes: 40 Hz (0.36), 110 Hz (0.28), 1000 Hz (0.14), 5000 Hz (0.06).
    let run_tone = |freq: f32, amp: f32| -> (f32, f32, f32, f32) {
        let mut dsp = DspProcessor::new(sr, DspConfig::default());
        let mut peaks = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        for n in 0..(sr / 2) {
            let t = n as f32 / sr as f32;
            // Smooth musical envelope (no 0-sample click discontinuity) exercising auto-gain & onset.
            let env = if n < sr / 4 {
                0.35
            } else {
                let p = ((n - sr / 4) as f32 / sr as f32) % 0.18;
                let atk = (p / 0.012).clamp(0.0, 1.0);
                let rel = (-(p - 0.012).max(0.0) * 18.0).exp();
                0.15 + 0.85 * atk * rel
            };
            let s = (2.0 * PI * freq * t).sin() * amp * env;
            let _ = dsp.process_frame(s, s);
            if n >= sr / 4 {
                peaks.0 = peaks.0.max(dsp.sub_bass_energy);
                peaks.1 = peaks.1.max(dsp.kick_energy);
                peaks.2 = peaks.2.max(dsp.mid_energy);
                peaks.3 = peaks.3.max(dsp.high_energy);
            }
        }
        peaks
    };

    let (sub_s, sub_k, sub_m, sub_h) = run_tone(40.0, 0.36);
    assert!(sub_s > 0.5 && sub_s > sub_k && sub_m < 0.05 && sub_h < 0.05,
        "40 Hz should dominate sub: ({sub_s:.3}, {sub_k:.3}, {sub_m:.3}, {sub_h:.3})");

    let (kick_s, kick_k, kick_m, kick_h) = run_tone(110.0, 0.28);
    assert!(kick_k > 0.5 && kick_k > kick_s && kick_m < 0.08 && kick_h < 0.05,
        "110 Hz should dominate kick: ({kick_s:.3}, {kick_k:.3}, {kick_m:.3}, {kick_h:.3})");

    let (mid_s, mid_k, mid_m, mid_h) = run_tone(1000.0, 0.14);
    assert!(mid_m > 0.5 && mid_s < 0.05 && mid_k < 0.05 && mid_h < 0.08,
        "1000 Hz should dominate mid: ({mid_s:.3}, {mid_k:.3}, {mid_m:.3}, {mid_h:.3})");

    let (hi_s, hi_k, hi_m, hi_h) = run_tone(5000.0, 0.06);
    assert!(hi_h > 0.5 && hi_s < 0.05 && hi_k < 0.05 && hi_m < 0.08,
        "5000 Hz (quiet amplitude 0.06!) should dominate high: ({hi_s:.3}, {hi_k:.3}, {hi_m:.3}, {hi_h:.3})");

    // Quiet noise floor must stay near 0 (auto-gain must NOT pin silence/hiss at 1.0).
    let mut dsp_noise = DspProcessor::new(sr, DspConfig::default());
    for n in 0..sr {
        let t = n as f32 / sr as f32;
        let hiss = (2.0 * PI * 5000.0 * t).sin() * 0.001 + (2.0 * PI * 1000.0 * t).sin() * 0.001;
        let _ = dsp_noise.process_frame(hiss, hiss);
    }
    assert!(dsp_noise.sub_bass_energy < 0.05 && dsp_noise.kick_energy < 0.05
        && dsp_noise.mid_energy < 0.05 && dsp_noise.high_energy < 0.05,
        "noise floor must stay gated near 0: sub={} kick={} mid={} high={}",
        dsp_noise.sub_bass_energy, dsp_noise.kick_energy, dsp_noise.mid_energy, dsp_noise.high_energy);
}

#[test]
fn realistic_music_kick_and_mid_levels_drive_lava_ranges() {
    // Realistic mastered pop/hip-hop stem (DSP/FX off): ~90 Hz punchy kick + 800 Hz vocal/synth bed.
    let sr = 48_000u32;
    let mut dsp = DspProcessor::new(sr, DspConfig::default());
    let mut peak_sub = 0.0_f32;
    let mut peak_kick = 0.0_f32;
    let mut peak_mid = 0.0_f32;
    let mut peak_high = 0.0_f32;
    let mut peak_rms = 0.0_f32;
    let mut trough_kick = 1.0_f32;
    for n in 0..sr {
        let t = n as f32 / sr as f32;
        let beat_t = t % 0.5; // 120 BPM
        let kick_env = (-beat_t * 18.0).exp();
        let kick = (2.0 * PI * (52.0 + 55.0 * (-beat_t * 32.0).exp()) * t).sin() * 0.34 * kick_env;
        let bed = (2.0 * PI * 800.0 * t).sin() * 0.09 + (2.0 * PI * 1400.0 * t).sin() * 0.06;
        let hat_t = t % 0.25;
        let hat = (2.0 * PI * 5200.0 * t).sin() * 0.05 * (-hat_t * 35.0).exp();
        let s = kick + bed + hat;
        let _ = dsp.process_frame(s, s);
        if n > sr / 2 {
            peak_sub = peak_sub.max(dsp.sub_bass_energy);
            peak_kick = peak_kick.max(dsp.kick_energy);
            trough_kick = trough_kick.min(dsp.kick_energy);
            peak_mid = peak_mid.max(dsp.mid_energy);
            peak_high = peak_high.max(dsp.high_energy);
            peak_rms = peak_rms.max(dsp.rms_energy);
        }
    }
    eprintln!(
        "realistic_music: sub={peak_sub:.3}, kick={trough_kick:.3}..{peak_kick:.3}, mid={peak_mid:.3}, high={peak_high:.3}, rms={peak_rms:.3}"
    );
    assert!(peak_kick > 0.55 && peak_kick - trough_kick > 0.25);
    assert!(peak_sub > 0.35);
    assert!(peak_mid > 0.50);
    assert!(peak_high > 0.50);
    assert!(peak_rms > 0.40);
}

#[test]
fn muffled_and_vinyl_fx_active_and_dsp_behavior() {
    let mut cfg_m = DspConfig::default();
    assert!(!cfg_m.is_fx_active());
    cfg_m.muffled_amount = 0.85;
    assert!(cfg_m.is_fx_active());

    let cfg_v = DspConfig {
        vinyl_amount: 0.7,
        ..Default::default()
    };
    assert!(cfg_v.is_fx_active());

    // Muffled 4th-order low-pass should heavily attenuate 6 kHz relative to 110 Hz mid-bass.
    let sr = 48_000u32;
    let mut dsp_low = DspProcessor::new(sr, cfg_m.clone());
    let mut dsp_hi = DspProcessor::new(sr, cfg_m);
    let mut rms_low = 0.0_f32;
    let mut rms_hi = 0.0_f32;
    for i in 0..8_000 {
        let t = i as f32 / sr as f32;
        let s_low = (2.0 * PI * 110.0 * t).sin() * 0.4;
        let s_hi = (2.0 * PI * 6_000.0 * t).sin() * 0.4;
        let (ol, _) = dsp_low.process_frame(s_low, s_low);
        let (oh, _) = dsp_hi.process_frame(s_hi, s_hi);
        if i >= 2_000 {
            rms_low += ol * ol;
            rms_hi += oh * oh;
        }
    }
    assert!(
        rms_low > rms_hi * 20.0,
        "muffled should preserve mid-bass over 6kHz highs: low={rms_low} hi={rms_hi}"
    );

    // Vinyl crackle should stay finite and fade out to zero on extended silence.
    let mut dsp_v = DspProcessor::new(sr, cfg_v);
    for _ in 0..1_024 {
        let (l, r) = dsp_v.process_frame(0.25, -0.25);
        assert!(l.is_finite() && r.is_finite());
    }
    for _ in 0..(sr * 2) {
        let _ = dsp_v.process_frame(0.0, 0.0);
    }
    let (sl, sr_out) = dsp_v.process_frame(0.0, 0.0);
    assert!(sl.abs() < 1e-4 && sr_out.abs() < 1e-4, "vinyl crackle should fade out on silence");
}
