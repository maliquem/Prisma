//! Perceptual OKLCH color math, APCA/WCAG automatic contrast solver,
//! 6 built-in material presets, Windows DWM accent sync, and `SavedLook`
//! persistence (`<data_dir>/shell_theme.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::core::w;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

use crate::ui::gfx::Color;

pub const SHELL_THEME_FILE: &str = "shell_theme.json";
pub const SHELL_THEME_SCHEMA_VERSION: u32 = 1;

pub const MIN_OPACITY: f32 = 0.35;
pub const MAX_OPACITY: f32 = 1.0;
pub const MAX_BLUR_PX: u8 = 40;
pub const MIN_BAR_THICKNESS_DIP: u16 = 32;
pub const MAX_BAR_THICKNESS_DIP: u16 = 72;
pub const MIN_ICON_SIZE_DIP: u16 = 16;
pub const MAX_ICON_SIZE_DIP: u16 = 32;
pub const MIN_TRAY_SPACING_DIP: u16 = 2;
pub const MAX_TRAY_SPACING_DIP: u16 = 16;
pub const MAX_CORNER_RADIUS_DIP: u16 = 24;
pub const MAX_SAVED_LOOKS: usize = 64;

/// Linear sRGB color in `[0.0, 1.0]` (can temporarily fall outside before gamut clipping).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearRgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// Non-linear sRGB color in `[0.0, 1.0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Srgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// Björn Ottosson Oklab perceptual coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

/// Björn Ottosson OKLCH polar perceptual coordinates (`l` in `0..=1`, `c >= 0`, `h` in `0..360`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

impl Srgb {
    #[inline]
    pub const fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }

    #[inline]
    pub fn from_rgb_u32(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xFF) as f64 / 255.0,
            g: ((rgb >> 8) & 0xFF) as f64 / 255.0,
            b: (rgb & 0xFF) as f64 / 255.0,
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub fn to_rgb_u32(self) -> u32 {
        let r = (sanitize_unit(self.r) * 255.0).round() as u32;
        let g = (sanitize_unit(self.g) * 255.0).round() as u32;
        let b = (sanitize_unit(self.b) * 255.0).round() as u32;
        (r << 16) | (g << 8) | b
    }

    #[inline]
    pub fn to_gfx(self, alpha: f32) -> Color {
        Color {
            r: sanitize_unit(self.r) as f32,
            g: sanitize_unit(self.g) as f32,
            b: sanitize_unit(self.b) as f32,
            a: sanitize_alpha(alpha),
        }
    }

    #[inline]
    pub fn to_linear(self) -> LinearRgb {
        LinearRgb {
            r: srgb_to_linear_channel(self.r),
            g: srgb_to_linear_channel(self.g),
            b: srgb_to_linear_channel(self.b),
        }
    }

    #[inline]
    pub fn to_oklab(self) -> Oklab {
        linear_rgb_to_oklab(self.to_linear())
    }

    #[inline]
    pub fn to_oklch(self) -> Oklch {
        oklab_to_oklch(self.to_oklab())
    }
}

#[inline]
fn sanitize_unit(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[inline]
fn sanitize_alpha(a: f32) -> f32 {
    if a.is_finite() { a.clamp(0.0, 1.0) } else { 1.0 }
}

/// Exact IEC 61966-2-1 sRGB -> Linear sRGB transfer function.
#[inline]
pub fn srgb_to_linear_channel(c: f64) -> f64 {
    let c = sanitize_unit(c);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Exact IEC 61966-2-1 Linear sRGB -> sRGB transfer function.
#[inline]
pub fn linear_to_srgb_channel(c: f64) -> f64 {
    let c = sanitize_unit(c);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Exact Björn Ottosson Linear sRGB -> Oklab transform.
pub fn linear_rgb_to_oklab(c: LinearRgb) -> Oklab {
    let l = 0.412_221_470_8 * c.r + 0.536_332_536_3 * c.g + 0.051_445_992_9 * c.b;
    let m = 0.211_903_498_2 * c.r + 0.680_699_545_1 * c.g + 0.107_396_956_6 * c.b;
    let s = 0.088_302_461_9 * c.r + 0.281_718_837_6 * c.g + 0.629_978_700_5 * c.b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    Oklab {
        l: 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_,
        a: 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_,
        b: 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_,
    }
}

/// Exact Björn Ottosson Oklab -> Linear sRGB transform (may be out-of-gamut).
pub fn oklab_to_linear_rgb(c: Oklab) -> LinearRgb {
    let l_ = c.l + 0.396_337_777_4 * c.a + 0.215_803_757_3 * c.b;
    let m_ = c.l - 0.105_561_345_8 * c.a - 0.063_854_172_8 * c.b;
    let s_ = c.l - 0.089_484_177_5 * c.a - 1.291_485_548_0 * c.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    LinearRgb {
        r: 4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        g: -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        b: -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    }
}

/// Oklab -> OKLCH with achromatic hue stabilization (zero NaN / hue jitter).
pub fn oklab_to_oklch(lab: Oklab) -> Oklch {
    let l = if lab.l.is_finite() { lab.l.clamp(0.0, 1.0) } else { 0.0 };
    let a = if lab.a.is_finite() { lab.a } else { 0.0 };
    let b = if lab.b.is_finite() { lab.b } else { 0.0 };
    let c = (a * a + b * b).sqrt();
    let h = if c < 1e-7 {
        0.0
    } else {
        b.atan2(a).to_degrees().rem_euclid(360.0)
    };
    Oklch { l, c, h }
}

/// OKLCH -> Oklab.
#[allow(dead_code)]
#[inline]
pub fn oklch_to_oklab(lch: Oklch) -> Oklab {
    let l = if lch.l.is_finite() { lch.l.clamp(0.0, 1.0) } else { 0.0 };
    let c = if lch.c.is_finite() && lch.c > 0.0 { lch.c } else { 0.0 };
    let h_rad = if lch.h.is_finite() {
        lch.h.rem_euclid(360.0).to_radians()
    } else {
        0.0
    };
    Oklab {
        l,
        a: c * h_rad.cos(),
        b: c * h_rad.sin(),
    }
}

#[inline]
fn linear_in_srgb_gamut(lin: LinearRgb, eps: f64) -> bool {
    lin.r >= -eps
        && lin.r <= 1.0 + eps
        && lin.g >= -eps
        && lin.g <= 1.0 + eps
        && lin.b >= -eps
        && lin.b <= 1.0 + eps
}

/// CSS Color 4 chroma binary-search gamut mapping from OKLCH to sRGB.
///
/// Preserves perceptual lightness `L` and hue `H` exactly with zero NaN or hue-shift
/// artifacts across pure black, pure white, extreme chroma, and saturated primaries.
pub fn oklch_to_srgb_clipped(lch: Oklch) -> Srgb {
    let l = if lch.l.is_finite() { lch.l.clamp(0.0, 1.0) } else { 0.0 };
    if l <= 0.0 {
        return Srgb::new(0.0, 0.0, 0.0);
    }
    if l >= 1.0 {
        return Srgb::new(1.0, 1.0, 1.0);
    }
    let c = if lch.c.is_finite() && lch.c > 0.0 { lch.c.min(0.6) } else { 0.0 };
    let h = if lch.h.is_finite() { lch.h.rem_euclid(360.0) } else { 0.0 };
    let h_rad = h.to_radians();
    let (sin_h, cos_h) = h_rad.sin_cos();

    // Fast path: already inside sRGB gamut (zero round-trip distortion).
    let direct = oklab_to_linear_rgb(Oklab { l, a: c * cos_h, b: c * sin_h });
    if linear_in_srgb_gamut(direct, 1e-7) {
        return Srgb {
            r: linear_to_srgb_channel(direct.r),
            g: linear_to_srgb_channel(direct.g),
            b: linear_to_srgb_channel(direct.b),
        };
    }

    // Binary search on chroma in [0, c] preserving exact (L, H).
    let mut lo = 0.0_f64;
    let mut hi = c;
    for _ in 0..32 {
        let mid = 0.5 * (lo + hi);
        let lin = oklab_to_linear_rgb(Oklab { l, a: mid * cos_h, b: mid * sin_h });
        if linear_in_srgb_gamut(lin, 0.0) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let clipped = oklab_to_linear_rgb(Oklab { l, a: lo * cos_h, b: lo * sin_h });
    Srgb {
        r: linear_to_srgb_channel(clipped.r),
        g: linear_to_srgb_channel(clipped.g),
        b: linear_to_srgb_channel(clipped.b),
    }
}

/// WCAG 2.1 relative luminance `Y` in `[0.0, 1.0]`.
#[inline]
pub fn relative_luminance(c: Srgb) -> f64 {
    let lin = c.to_linear();
    0.2126 * lin.r + 0.7152 * lin.g + 0.0722 * lin.b
}

/// WCAG 2.1 contrast ratio in `[1.0, 21.0]`.
#[inline]
pub fn wcag_contrast(fg: Srgb, bg: Srgb) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// APCA-W3 (0.0.98G-4g) perceptual lightness contrast `Lc`.
///
/// Positive `Lc` = dark text on light background (up to ~`+106.0`).
/// Negative `Lc` = light text on dark background (down to ~`-108.0`).
pub fn apca_contrast(text: Srgb, bg: Srgb) -> f64 {
    const MAIN_TRC: f64 = 2.4;
    const S_RCO: f64 = 0.212_672_9;
    const S_GCO: f64 = 0.715_152_2;
    const S_BCO: f64 = 0.072_175_0;
    const BLK_THRS: f64 = 0.022;
    const BLK_CLMP: f64 = 1.414;
    const DELTA_Y_MIN: f64 = 0.0005;
    const NORM_BG: f64 = 0.56;
    const NORM_TXT: f64 = 0.57;
    const REV_BG: f64 = 0.65;
    const REV_TXT: f64 = 0.62;
    const SCALE_BOW: f64 = 1.14;
    const SCALE_WOB: f64 = 1.14;
    const LO_BOW_OFFSET: f64 = 0.027;
    const LO_WOB_OFFSET: f64 = 0.027;
    const LO_CLIP: f64 = 0.1;

    let soft_clamp = |y: f64| -> f64 {
        if y < BLK_THRS {
            y + (BLK_THRS - y).powf(BLK_CLMP)
        } else {
            y
        }
    };
    let apca_y = |c: Srgb| -> f64 {
        let r = sanitize_unit(c.r).powf(MAIN_TRC);
        let g = sanitize_unit(c.g).powf(MAIN_TRC);
        let b = sanitize_unit(c.b).powf(MAIN_TRC);
        soft_clamp(S_RCO * r + S_GCO * g + S_BCO * b)
    };

    let y_txt = apca_y(text);
    let y_bg = apca_y(bg);
    if (y_bg - y_txt).abs() < DELTA_Y_MIN {
        return 0.0;
    }

    if y_bg > y_txt {
        let sapc = (y_bg.powf(NORM_BG) - y_txt.powf(NORM_TXT)) * SCALE_BOW;
        if sapc < LO_CLIP {
            0.0
        } else {
            (sapc - LO_BOW_OFFSET) * 100.0
        }
    } else {
        let sapc = (y_bg.powf(REV_BG) - y_txt.powf(REV_TXT)) * SCALE_WOB;
        if sapc > -LO_CLIP {
            0.0
        } else {
            (sapc + LO_WOB_OFFSET) * 100.0
        }
    }
}

/// Target surface role for independent color/opacity resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShellSurfaceKind {
    Bar,
    Flyout,
    Files,
}

/// 6 built-in Prisma Shell materials / aesthetic worlds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ShellMaterial {
    ObsidianMatte = 0,
    LiquidGlass = 1,
    Graphite = 2,
    Abyssal = 3,
    EditorialLight = 4,
    CompactClassic = 5,
}

impl ShellMaterial {
    pub const ALL: [ShellMaterial; 6] = [
        ShellMaterial::ObsidianMatte,
        ShellMaterial::LiquidGlass,
        ShellMaterial::Graphite,
        ShellMaterial::Abyssal,
        ShellMaterial::EditorialLight,
        ShellMaterial::CompactClassic,
    ];

    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => ShellMaterial::ObsidianMatte,
            1 => ShellMaterial::LiquidGlass,
            2 => ShellMaterial::Graphite,
            3 => ShellMaterial::Abyssal,
            4 => ShellMaterial::EditorialLight,
            5 => ShellMaterial::CompactClassic,
            _ => ShellMaterial::ObsidianMatte,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            ShellMaterial::ObsidianMatte => "Obsidian Matte",
            ShellMaterial::LiquidGlass => "Liquid Glass",
            ShellMaterial::Graphite => "Graphite",
            ShellMaterial::Abyssal => "Abyssal",
            ShellMaterial::EditorialLight => "Editorial Light",
            ShellMaterial::CompactClassic => "Compact Classic",
        }
    }
}

/// Per-Monitor DPI V2 logical geometry metrics (in DIPs, scaled at 96 DPI base).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellMetrics {
    pub bar_thickness_dip: u16,
    pub icon_size_dip: u16,
    pub tray_spacing_dip: u16,
    pub corner_radius_dip: u16,
}

impl Default for ShellMetrics {
    fn default() -> Self {
        Self {
            bar_thickness_dip: 44,
            icon_size_dip: 22,
            tray_spacing_dip: 6,
            corner_radius_dip: 10,
        }
    }
}

impl ShellMetrics {
    pub fn sanitized(self) -> Self {
        Self {
            bar_thickness_dip: self.bar_thickness_dip.clamp(MIN_BAR_THICKNESS_DIP, MAX_BAR_THICKNESS_DIP),
            icon_size_dip: self.icon_size_dip.clamp(MIN_ICON_SIZE_DIP, MAX_ICON_SIZE_DIP),
            tray_spacing_dip: self.tray_spacing_dip.clamp(MIN_TRAY_SPACING_DIP, MAX_TRAY_SPACING_DIP),
            corner_radius_dip: self.corner_radius_dip.min(MAX_CORNER_RADIUS_DIP),
        }
    }

    /// Converts a DIP measurement to physical pixels for a monitor's Per-Monitor V2 DPI.
    #[inline]
    pub fn scale_px(dip: u16, dpi: u32) -> i32 {
        let dpi = dpi.max(96) as f32;
        ((dip as f32) * (dpi / 96.0)).round() as i32
    }

    #[allow(dead_code)]
    #[inline]
    pub fn bar_thickness_px(self, dpi: u32) -> i32 {
        Self::scale_px(self.sanitized().bar_thickness_dip, dpi)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn icon_size_px(self, dpi: u32) -> i32 {
        Self::scale_px(self.sanitized().icon_size_dip, dpi)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn tray_spacing_px(self, dpi: u32) -> i32 {
        Self::scale_px(self.sanitized().tray_spacing_dip, dpi)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn corner_radius_px(self, dpi: u32) -> i32 {
        Self::scale_px(self.sanitized().corner_radius_dip, dpi)
    }
}

/// Complete user-configurable Shell theme definition.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellTheme {
    pub material: ShellMaterial,
    pub sync_windows_accent: bool,
    pub accent_rgb: u32,
    pub bar_surface_rgb: u32,
    pub flyout_surface_rgb: u32,
    pub files_surface_rgb: u32,
    pub bar_opacity: f32,
    pub flyout_opacity: f32,
    pub files_opacity: f32,
    pub blur_px: u8,
    pub metrics: ShellMetrics,
}

impl Default for ShellTheme {
    fn default() -> Self {
        Self::from_preset(ShellMaterial::ObsidianMatte)
    }
}

impl ShellTheme {
    /// Returns one of the 6 curated Prisma Shell presets.
    pub fn from_preset(material: ShellMaterial) -> Self {
        match material {
            ShellMaterial::ObsidianMatte => Self {
                material,
                sync_windows_accent: false,
                accent_rgb: 0x72C6FF,
                bar_surface_rgb: 0x0D1016,
                flyout_surface_rgb: 0x11151C,
                files_surface_rgb: 0x0F1217,
                bar_opacity: 0.94,
                flyout_opacity: 0.96,
                files_opacity: 0.98,
                blur_px: 12,
                metrics: ShellMetrics {
                    bar_thickness_dip: 44,
                    icon_size_dip: 22,
                    tray_spacing_dip: 6,
                    corner_radius_dip: 10,
                },
            },
            ShellMaterial::LiquidGlass => Self {
                material,
                sync_windows_accent: true,
                accent_rgb: 0x7DD3FC,
                bar_surface_rgb: 0x0E1420,
                flyout_surface_rgb: 0x121A28,
                files_surface_rgb: 0x111722,
                bar_opacity: 0.64,
                flyout_opacity: 0.72,
                files_opacity: 0.82,
                blur_px: 32,
                metrics: ShellMetrics {
                    bar_thickness_dip: 46,
                    icon_size_dip: 22,
                    tray_spacing_dip: 8,
                    corner_radius_dip: 14,
                },
            },
            ShellMaterial::Graphite => Self {
                material,
                sync_windows_accent: false,
                accent_rgb: 0x94A3B8,
                bar_surface_rgb: 0x191B1F,
                flyout_surface_rgb: 0x202328,
                files_surface_rgb: 0x1C1E22,
                bar_opacity: 0.92,
                flyout_opacity: 0.94,
                files_opacity: 0.98,
                blur_px: 16,
                metrics: ShellMetrics {
                    bar_thickness_dip: 44,
                    icon_size_dip: 20,
                    tray_spacing_dip: 6,
                    corner_radius_dip: 8,
                },
            },
            ShellMaterial::Abyssal => Self {
                material,
                sync_windows_accent: false,
                accent_rgb: 0x38BDF8,
                bar_surface_rgb: 0x050811,
                flyout_surface_rgb: 0x080E1C,
                files_surface_rgb: 0x060B16,
                bar_opacity: 0.90,
                flyout_opacity: 0.92,
                files_opacity: 0.96,
                blur_px: 20,
                metrics: ShellMetrics {
                    bar_thickness_dip: 44,
                    icon_size_dip: 22,
                    tray_spacing_dip: 6,
                    corner_radius_dip: 12,
                },
            },
            ShellMaterial::EditorialLight => Self {
                material,
                sync_windows_accent: false,
                accent_rgb: 0x0284C7,
                bar_surface_rgb: 0xF0F2F6,
                flyout_surface_rgb: 0xF8F9FB,
                files_surface_rgb: 0xFFFFFF,
                bar_opacity: 0.88,
                flyout_opacity: 0.94,
                files_opacity: 0.98,
                blur_px: 18,
                metrics: ShellMetrics {
                    bar_thickness_dip: 44,
                    icon_size_dip: 22,
                    tray_spacing_dip: 6,
                    corner_radius_dip: 10,
                },
            },
            ShellMaterial::CompactClassic => Self {
                material,
                sync_windows_accent: false,
                accent_rgb: 0x60A5FA,
                bar_surface_rgb: 0x12151B,
                flyout_surface_rgb: 0x161A22,
                files_surface_rgb: 0x14171D,
                bar_opacity: 0.96,
                flyout_opacity: 0.97,
                files_opacity: 1.0,
                blur_px: 6,
                metrics: ShellMetrics {
                    bar_thickness_dip: 36,
                    icon_size_dip: 18,
                    tray_spacing_dip: 4,
                    corner_radius_dip: 4,
                },
            },
        }
    }

    pub fn sanitized(self) -> Self {
        let clamp_op = |v: f32| if v.is_finite() { v.clamp(MIN_OPACITY, MAX_OPACITY) } else { 0.92 };
        Self {
            material: self.material,
            sync_windows_accent: self.sync_windows_accent,
            accent_rgb: self.accent_rgb & 0x00FF_FFFF,
            bar_surface_rgb: self.bar_surface_rgb & 0x00FF_FFFF,
            flyout_surface_rgb: self.flyout_surface_rgb & 0x00FF_FFFF,
            files_surface_rgb: self.files_surface_rgb & 0x00FF_FFFF,
            bar_opacity: clamp_op(self.bar_opacity),
            flyout_opacity: clamp_op(self.flyout_opacity),
            files_opacity: clamp_op(self.files_opacity),
            blur_px: self.blur_px.min(MAX_BLUR_PX),
            metrics: self.metrics.sanitized(),
        }
    }

    /// Returns the active accent color, reading Windows DWM colorization when `sync_windows_accent` is true.
    pub fn effective_accent_rgb(&self) -> u32 {
        if self.sync_windows_accent {
            if let Some(win_accent) = query_windows_accent_rgb() {
                return win_accent;
            }
        }
        self.accent_rgb & 0x00FF_FFFF
    }

    #[inline]
    pub fn surface_rgb(&self, kind: ShellSurfaceKind) -> u32 {
        match kind {
            ShellSurfaceKind::Bar => self.bar_surface_rgb & 0x00FF_FFFF,
            ShellSurfaceKind::Flyout => self.flyout_surface_rgb & 0x00FF_FFFF,
            ShellSurfaceKind::Files => self.files_surface_rgb & 0x00FF_FFFF,
        }
    }

    #[inline]
    pub fn surface_opacity(&self, kind: ShellSurfaceKind) -> f32 {
        let s = self.sanitized();
        match kind {
            ShellSurfaceKind::Bar => s.bar_opacity,
            ShellSurfaceKind::Flyout => s.flyout_opacity,
            ShellSurfaceKind::Files => s.files_opacity,
        }
    }

    /// Resolves a guaranteed-legible Direct2D token palette for `kind` using an explicit accent override.
    pub fn resolve_surface_with_accent(&self, kind: ShellSurfaceKind, accent_rgb: u32) -> ResolvedShellPalette {
        let s = self.sanitized();
        let surface_rgb = s.surface_rgb(kind);
        let opacity = s.surface_opacity(kind);
        solve_surface_palette(surface_rgb, accent_rgb & 0x00FF_FFFF, opacity, s.blur_px, s.material)
    }

    /// Resolves a guaranteed-legible Direct2D token palette for `kind` (syncing Windows DWM accent if enabled).
    #[allow(dead_code)]
    pub fn resolve_surface(&self, kind: ShellSurfaceKind) -> ResolvedShellPalette {
        self.resolve_surface_with_accent(kind, self.effective_accent_rgb())
    }

    /// Resolves all three independent surfaces (Bar, Flyout, Files) in one pass.
    #[allow(dead_code)]
    pub fn resolve_all(&self) -> ResolvedShellTheme {
        let s = self.sanitized();
        let accent = s.effective_accent_rgb();
        ResolvedShellTheme {
            bar: s.resolve_surface_with_accent(ShellSurfaceKind::Bar, accent),
            flyout: s.resolve_surface_with_accent(ShellSurfaceKind::Flyout, accent),
            files: s.resolve_surface_with_accent(ShellSurfaceKind::Files, accent),
            effective_accent_rgb: accent,
            metrics: s.metrics,
        }
    }
}

/// Complete Direct2D token palette for a single shell surface (Bar, Flyout, or Files).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedShellPalette {
    pub bg: Color,
    pub surface: Color,
    pub card: Color,
    pub card_hover: Color,
    pub border: Color,
    pub specular_rim: Color,
    pub text: Color,
    pub text2: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_pill_bg: Color,
    pub on_accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub danger: Color,
    pub is_dark: bool,
    pub opacity: f32,
    pub blur_px: u8,
    pub material: ShellMaterial,
    pub surface_rgb: u32,
}

/// All three surface palettes resolved together for a `ShellTheme`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedShellTheme {
    pub bar: ResolvedShellPalette,
    pub flyout: ResolvedShellPalette,
    pub files: ResolvedShellPalette,
    pub effective_accent_rgb: u32,
    pub metrics: ShellMetrics,
}

/// Queries live Windows accent color via `DwmGetColorizationColor`, falling back to
/// `HKCU\Software\Microsoft\Windows\DWM\AccentColor` (DWORD `0xAABBGGRR`).
pub fn query_windows_accent_rgb() -> Option<u32> {
    let mut color = 0u32;
    let mut opaque = windows::core::BOOL(0);
    if unsafe { DwmGetColorizationColor(&mut color, &mut opaque) }.is_ok() {
        let rgb = color & 0x00FF_FFFF;
        if rgb != 0 {
            return Some(rgb);
        }
    }
    query_registry_accent_rgb()
}

fn query_registry_accent_rgb() -> Option<u32> {
    let mut abgr = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut abgr as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let r = abgr & 0xFF;
    let g = (abgr >> 8) & 0xFF;
    let b = (abgr >> 16) & 0xFF;
    let rgb = (r << 16) | (g << 8) | b;
    (rgb != 0).then_some(rgb)
}

/// Picks a legible foreground color on top of `bgs` satisfying both APCA `|Lc| >= min_lc`
/// and WCAG `>= min_wcag` whenever mathematically achievable, preserving subtle tint when possible.
fn solve_contrast_color(
    bgs: &[Srgb],
    hue: f64,
    desired_chroma: f64,
    prefer_light: bool,
    min_lc: f64,
    min_wcag: f64,
) -> Srgb {
    let worst_metrics = |cand: Srgb| -> (f64, f64) {
        let mut w_lc = f64::INFINITY;
        let mut w_wcag = f64::INFINITY;
        for &bg in bgs {
            w_lc = w_lc.min(apca_contrast(cand, bg).abs());
            w_wcag = w_wcag.min(wcag_contrast(cand, bg));
        }
        (w_lc, w_wcag)
    };

    let target_lc = min_lc + 0.5;
    let target_wcag = min_wcag + 0.05;

    let search_direction = |go_light: bool, chroma: f64| -> Option<Srgb> {
        // Check if extreme end of this polarity can satisfy both targets.
        let extreme_l = if go_light { 1.0 } else { 0.0 };
        let extreme = oklch_to_srgb_clipped(Oklch { l: extreme_l, c: 0.0, h: hue });
        let (ex_lc, ex_wcag) = worst_metrics(extreme);
        if ex_lc < min_lc || ex_wcag < min_wcag {
            return None;
        }
        if ex_lc < target_lc || ex_wcag < target_wcag {
            return Some(extreme);
        }

        // Start from the closest background lightness and move toward extreme_l to find the
        // gentlest lightness that meets both APCA and WCAG targets with f32/8-bit rounding margin.
        let avg_bg_l = bgs.iter().map(|b| b.to_oklch().l).sum::<f64>() / (bgs.len().max(1) as f64);
        let mut lo = avg_bg_l;
        let mut hi = extreme_l;
        for _ in 0..24 {
            let mid = 0.5 * (lo + hi);
            let cand = oklch_to_srgb_clipped(Oklch { l: mid, c: chroma, h: hue });
            let (lc, wcag) = worst_metrics(cand);
            if lc >= target_lc && wcag >= target_wcag {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let solved = oklch_to_srgb_clipped(Oklch { l: hi, c: chroma, h: hue });
        let (lc, wcag) = worst_metrics(solved);
        if lc >= target_lc && wcag >= target_wcag {
            Some(solved)
        } else {
            Some(extreme)
        }
    };

    // 1. Try preferred polarity with requested chroma, then achromatic.
    if let Some(c) = search_direction(prefer_light, desired_chroma) {
        return c;
    }
    if desired_chroma > 0.0 {
        if let Some(c) = search_direction(prefer_light, 0.0) {
            return c;
        }
    }
    // 2. Try opposite polarity (handles extreme user surfaces like bright cyan or pure white).
    if let Some(c) = search_direction(!prefer_light, desired_chroma) {
        return c;
    }
    if desired_chroma > 0.0 {
        if let Some(c) = search_direction(!prefer_light, 0.0) {
            return c;
        }
    }
    // 3. Fallback for mathematically unsolvable mid-gray surfaces (#808080): pick pure black
    //    or pure white maximizing worst-case normalized contrast across APCA and WCAG.
    let white = Srgb::new(1.0, 1.0, 1.0);
    let black = Srgb::new(0.0, 0.0, 0.0);
    let (w_lc, w_wcag) = worst_metrics(white);
    let (b_lc, b_wcag) = worst_metrics(black);
    let w_score = (w_lc / min_lc.max(1.0)).min(w_wcag / min_wcag.max(1.0));
    let b_score = (b_lc / min_lc.max(1.0)).min(b_wcag / min_wcag.max(1.0));
    if w_score >= b_score { white } else { black }
}

/// Returns true if either pure white or pure black achieves guaranteed legible
/// `on_accent` contrast (`|Lc| >= 61` and `WCAG >= 4.55`) over `cand` with rounding margin.
#[inline]
fn has_legible_on_accent(cand: Srgb) -> bool {
    let white = Srgb::new(1.0, 1.0, 1.0);
    let black = Srgb::new(0.0, 0.0, 0.0);
    let white_ok = apca_contrast(white, cand).abs() >= 61.0 && wcag_contrast(white, cand) >= 4.55;
    let black_ok = apca_contrast(black, cand).abs() >= 61.0 && wcag_contrast(black, cand) >= 4.55;
    white_ok || black_ok
}

/// Adjusts an accent or semantic hue's lightness in OKLCH to preserve hue and chroma
/// while guaranteeing minimum WCAG/APCA contrast against `bgs` (and optionally `on_accent` headroom).
fn solve_chromatic_token(
    bgs: &[Srgb],
    base_lch: Oklch,
    prefer_light: bool,
    min_wcag: f64,
    min_lc: f64,
    require_on_accent_headroom: bool,
) -> Srgb {
    let passes = |c: Srgb| -> bool {
        let bg_ok = bgs
            .iter()
            .all(|&bg| wcag_contrast(c, bg) >= min_wcag && apca_contrast(c, bg).abs() >= min_lc);
        bg_ok && (!require_on_accent_headroom || has_legible_on_accent(c))
    };

    // Keep exact input color if it already meets contrast requirements.
    let direct = oklch_to_srgb_clipped(base_lch);
    if passes(direct) {
        return direct;
    }

    // Search lightness toward preferred polarity first, then opposite polarity.
    for go_light in [prefer_light, !prefer_light] {
        let mut best: Option<(f64, Srgb)> = None;
        for step in 1..=48 {
            let t = step as f64 / 48.0;
            let target_l = if go_light {
                base_lch.l + (0.98 - base_lch.l) * t
            } else {
                base_lch.l * (1.0 - t)
            };
            let cand = oklch_to_srgb_clipped(Oklch {
                l: target_l.clamp(0.02, 0.98),
                c: base_lch.c,
                h: base_lch.h,
            });
            if passes(cand) {
                let dist = (target_l - base_lch.l).abs();
                if best.as_ref().map(|(d, _)| dist < *d).unwrap_or(true) {
                    best = Some((dist, cand));
                }
                break;
            }
        }
        if let Some((_, c)) = best {
            return c;
        }
    }

    // Last resort: solve with reduced chroma so contrast is never violated.
    let fallback = solve_contrast_color(bgs, base_lch.h, base_lch.c * 0.45, prefer_light, min_lc, min_wcag);
    if !require_on_accent_headroom || has_legible_on_accent(fallback) {
        return fallback;
    }
    if prefer_light { Srgb::new(1.0, 1.0, 1.0) } else { Srgb::new(0.0, 0.0, 0.0) }
}

fn solve_surface_palette(
    surface_rgb: u32,
    accent_rgb: u32,
    opacity: f32,
    blur_px: u8,
    material: ShellMaterial,
) -> ResolvedShellPalette {
    let base_srgb = Srgb::from_rgb_u32(surface_rgb);
    let base_lch = base_srgb.to_oklch();

    // Decide polarity by perceptual lightness and actual black/white APCA headroom.
    let white_lc = apca_contrast(Srgb::new(1.0, 1.0, 1.0), base_srgb).abs();
    let black_lc = apca_contrast(Srgb::new(0.0, 0.0, 0.0), base_srgb).abs();
    let is_dark = white_lc >= black_lc;

    // Derive layered depth surfaces in OKLCH preserving surface hue without muddy RGB offsets.
    let (bg_dl, card_dl, hover_dl) = if is_dark {
        match material {
            ShellMaterial::Abyssal => (-0.025, 0.045, 0.085),
            ShellMaterial::LiquidGlass => (-0.020, 0.055, 0.100),
            ShellMaterial::CompactClassic => (-0.015, 0.035, 0.070),
            _ => (-0.020, 0.045, 0.085),
        }
    } else {
        (-0.035, -0.025, -0.055)
    };

    // Derive monotonic elevated card/hover surfaces in OKLCH so mid-tone custom colors
    // never collapse card == card_hover or invert elevation direction.
    let bg_srgb = oklch_to_srgb_clipped(Oklch {
        l: (base_lch.l + bg_dl).clamp(0.0, 1.0),
        c: base_lch.c * 0.95,
        h: base_lch.h,
    });
    let (card_l, hover_l) = if is_dark {
        let c_l = (base_lch.l + card_dl).clamp(0.04, 0.90);
        let h_l = (base_lch.l + hover_dl).max(c_l + 0.025).clamp(0.06, 0.95);
        (c_l, h_l)
    } else {
        let c_l = (base_lch.l + card_dl).clamp(0.10, 0.96);
        let h_l = (base_lch.l + hover_dl).min(c_l - 0.025).clamp(0.05, 0.94);
        (c_l, h_l)
    };
    let card_srgb = oklch_to_srgb_clipped(Oklch {
        l: card_l,
        c: (base_lch.c * 0.92).min(0.14),
        h: base_lch.h,
    });
    let card_hover_srgb = oklch_to_srgb_clipped(Oklch {
        l: hover_l,
        c: (base_lch.c * 0.90).min(0.14),
        h: base_lch.h,
    });

    // Solve primary, secondary, and muted text against surface, card, and hover backgrounds.
    let text_bgs = [base_srgb, card_srgb, card_hover_srgb];
    let text_chroma = if base_lch.c > 0.02 { 0.010 } else { 0.0 };
    let text_srgb = solve_contrast_color(&text_bgs, base_lch.h, text_chroma, is_dark, 75.0, 7.0);
    // Guarantee minimum >= 60 Lc / >= 4.5 WCAG even if 75/7.0 was tight on extreme surfaces.
    let text_srgb = if text_bgs.iter().all(|&b| apca_contrast(text_srgb, b).abs() >= 60.0 && wcag_contrast(text_srgb, b) >= 4.5) {
        text_srgb
    } else {
        solve_contrast_color(&text_bgs, base_lch.h, 0.0, is_dark, 60.0, 4.5)
    };
    let text2_srgb = solve_contrast_color(&text_bgs, base_lch.h, text_chroma * 1.1, is_dark, 60.0, 4.5);
    let muted_srgb = solve_contrast_color(&text_bgs, base_lch.h, text_chroma * 1.2, is_dark, 42.0, 3.0);

    // Solve accent color against surface/card with guaranteed on_accent headroom, then solve `on_accent`.
    let raw_accent_lch = Srgb::from_rgb_u32(accent_rgb).to_oklch();
    let accent_srgb = solve_chromatic_token(&text_bgs, raw_accent_lch, is_dark, 3.0, 35.0, true);
    let on_accent_prefer_light = apca_contrast(Srgb::new(1.0, 1.0, 1.0), accent_srgb).abs()
        >= apca_contrast(Srgb::new(0.0, 0.0, 0.0), accent_srgb).abs();
    let on_accent_srgb = solve_contrast_color(&[accent_srgb], raw_accent_lch.h, 0.0, on_accent_prefer_light, 60.0, 4.5);

    // Accent translucent pill fill.
    let pill_alpha = if is_dark { 0.20 } else { 0.14 };

    // Semantic status colors (emerald, amber, crimson) contrast-solved against surface/card.
    let ok_srgb = solve_chromatic_token(
        &text_bgs,
        Oklch { l: if is_dark { 0.78 } else { 0.48 }, c: 0.16, h: 155.0 },
        is_dark,
        3.5,
        40.0,
        false,
    );
    let warn_srgb = solve_chromatic_token(
        &text_bgs,
        Oklch { l: if is_dark { 0.80 } else { 0.52 }, c: 0.15, h: 72.0 },
        is_dark,
        3.5,
        40.0,
        false,
    );
    let danger_srgb = solve_chromatic_token(
        &text_bgs,
        Oklch { l: if is_dark { 0.70 } else { 0.50 }, c: 0.20, h: 25.0 },
        is_dark,
        3.5,
        40.0,
        false,
    );

    // Hairline borders and specular rim calibrated per material.
    let border_srgb = oklch_to_srgb_clipped(Oklch {
        l: if is_dark { (base_lch.l + 0.18).min(0.55) } else { (base_lch.l - 0.18).max(0.45) },
        c: (base_lch.c * 0.6).min(0.06),
        h: base_lch.h,
    });
    let border_alpha = match material {
        ShellMaterial::LiquidGlass => if is_dark { 0.26 } else { 0.20 },
        ShellMaterial::EditorialLight => 0.18,
        ShellMaterial::CompactClassic => 0.45,
        _ => if is_dark { 0.36 } else { 0.22 },
    };
    let specular_rim = match material {
        ShellMaterial::LiquidGlass => {
            if is_dark {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.34 }
            } else {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.78 }
            }
        }
        ShellMaterial::Abyssal => Color { r: 0.75, g: 0.88, b: 1.0, a: 0.16 },
        ShellMaterial::EditorialLight => Color { r: 1.0, g: 1.0, b: 1.0, a: 0.65 },
        _ => {
            if is_dark {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.10 }
            } else {
                Color { r: 1.0, g: 1.0, b: 1.0, a: 0.45 }
            }
        }
    };

    ResolvedShellPalette {
        bg: bg_srgb.to_gfx(opacity),
        surface: base_srgb.to_gfx(opacity),
        card: card_srgb.to_gfx((opacity + 0.04).min(1.0)),
        card_hover: card_hover_srgb.to_gfx((opacity + 0.06).min(1.0)),
        border: border_srgb.to_gfx(border_alpha),
        specular_rim,
        text: text_srgb.to_gfx(1.0),
        text2: text2_srgb.to_gfx(1.0),
        muted: muted_srgb.to_gfx(1.0),
        accent: accent_srgb.to_gfx(1.0),
        accent_pill_bg: accent_srgb.to_gfx(pill_alpha),
        on_accent: on_accent_srgb.to_gfx(1.0),
        ok: ok_srgb.to_gfx(1.0),
        warn: warn_srgb.to_gfx(1.0),
        danger: danger_srgb.to_gfx(1.0),
        is_dark,
        opacity,
        blur_px,
        material,
        surface_rgb,
    }
}

/// User-named Saved Look persisted in `<data_dir>/shell_theme.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLook {
    pub name: String,
    pub theme: ShellTheme,
}

/// Persisted Shell theme configuration and Saved Looks catalog (`<data_dir>/shell_theme.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellThemeStore {
    pub version: u32,
    pub active: ShellTheme,
    pub active_look: Option<String>,
    pub looks: Vec<SavedLook>,
}

impl Default for ShellThemeStore {
    fn default() -> Self {
        Self {
            version: SHELL_THEME_SCHEMA_VERSION,
            active: ShellTheme::default(),
            active_look: Some(ShellMaterial::ObsidianMatte.display_name().to_string()),
            looks: Vec::new(),
        }
    }
}

#[inline]
fn eq_look_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl ShellThemeStore {
    /// Returns the 6 built-in curated material presets as `SavedLook` entries.
    pub fn builtin_presets() -> [SavedLook; 6] {
        ShellMaterial::ALL.map(|m| SavedLook {
            name: m.display_name().to_string(),
            theme: ShellTheme::from_preset(m),
        })
    }

    /// Clamps all numeric fields, strips blank look names, deduplicates case-insensitively,
    /// and enforces `MAX_SAVED_LOOKS`.
    pub fn sanitized(self) -> Self {
        let mut seen = std::collections::HashSet::<String>::new();
        let mut looks = Vec::with_capacity(self.looks.len().min(MAX_SAVED_LOOKS));
        for look in self.looks {
            let trimmed = look.name.trim();
            if trimmed.is_empty() || trimmed.len() > 64 {
                continue;
            }
            let key = trimmed.to_lowercase();
            if !seen.insert(key) {
                continue;
            }
            looks.push(SavedLook {
                name: trimmed.to_string(),
                theme: look.theme.sanitized(),
            });
            if looks.len() >= MAX_SAVED_LOOKS {
                break;
            }
        }
        Self {
            version: SHELL_THEME_SCHEMA_VERSION,
            active: self.active.sanitized(),
            active_look: self
                .active_look
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s.len() <= 64),
            looks,
        }
    }

    #[allow(dead_code)]
    pub fn create_look(&mut self, name: &str, theme: ShellTheme) -> Result<(), String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Look name cannot be empty".into());
        }
        if trimmed.len() > 64 {
            return Err("Look name exceeds 64 bytes".into());
        }
        if self.looks.len() >= MAX_SAVED_LOOKS {
            return Err(format!("Maximum of {MAX_SAVED_LOOKS} saved looks reached"));
        }
        if self.looks.iter().any(|l| eq_look_name(&l.name, trimmed)) {
            return Err(format!("Saved look '{trimmed}' already exists"));
        }
        self.looks.push(SavedLook {
            name: trimmed.to_string(),
            theme: theme.sanitized(),
        });
        Ok(())
    }

    /// Applies a look by name (searching user-saved looks first, then built-in presets).
    #[allow(dead_code)]
    pub fn apply_look(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        if let Some(found) = self.looks.iter().find(|l| eq_look_name(&l.name, trimmed)) {
            self.active = found.theme.sanitized();
            self.active_look = Some(found.name.clone());
            return true;
        }
        for preset in Self::builtin_presets() {
            if eq_look_name(&preset.name, trimmed) {
                self.active = preset.theme;
                self.active_look = Some(preset.name);
                return true;
            }
        }
        false
    }

    #[allow(dead_code)]
    pub fn rename_look(&mut self, old_name: &str, new_name: &str) -> Result<(), String> {
        let old_trimmed = old_name.trim();
        let new_trimmed = new_name.trim();
        if new_trimmed.is_empty() {
            return Err("New look name cannot be empty".into());
        }
        if new_trimmed.len() > 64 {
            return Err("New look name exceeds 64 bytes".into());
        }
        let Some(idx) = self.looks.iter().position(|l| eq_look_name(&l.name, old_trimmed)) else {
            return Err(format!("Saved look '{old_trimmed}' not found"));
        };
        if self
            .looks
            .iter()
            .enumerate()
            .any(|(i, l)| i != idx && eq_look_name(&l.name, new_trimmed))
        {
            return Err(format!("Saved look '{new_trimmed}' already exists"));
        }
        let was_active = self
            .active_look
            .as_deref()
            .map(|a| eq_look_name(a, &self.looks[idx].name))
            .unwrap_or(false);
        self.looks[idx].name = new_trimmed.to_string();
        if was_active {
            self.active_look = Some(new_trimmed.to_string());
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn delete_look(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        let Some(idx) = self.looks.iter().position(|l| eq_look_name(&l.name, trimmed)) else {
            return false;
        };
        let removed = self.looks.remove(idx);
        if self
            .active_look
            .as_deref()
            .map(|a| eq_look_name(a, &removed.name))
            .unwrap_or(false)
        {
            self.active_look = None;
        }
        true
    }

    pub fn default_path() -> PathBuf {
        crate::config::data_dir().join(SHELL_THEME_FILE)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        let clean = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        serde_json::from_slice::<Self>(clean)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Atomically persists the theme store with user-SID DACL protection and symlink refusal.
    #[allow(dead_code)]
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let clean = self.clone().sanitized();
        let json = serde_json::to_vec_pretty(&clean)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        crate::sys::write_private_file(path, &json)
    }

    #[allow(dead_code)]
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::default_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_roundtrip_in_gamut_srgb_under_1e_4() {
        let samples = [
            0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0x00FFFF, 0xFF00FF,
            0x0F1217, 0x72C6FF, 0x56E39F, 0xFFB469, 0xFF6464, 0x808080, 0x1E293B, 0xF5F6F8,
            0x3B0764, 0x14532D, 0x7C2D12, 0x0284C7,
        ];
        for rgb in samples {
            let src = Srgb::from_rgb_u32(rgb);
            let lch = src.to_oklch();
            assert!(lch.l.is_finite() && lch.c.is_finite() && lch.h.is_finite());
            let dst = oklch_to_srgb_clipped(lch);
            assert!(
                (src.r - dst.r).abs() < 1e-4
                    && (src.g - dst.g).abs() < 1e-4
                    && (src.b - dst.b).abs() < 1e-4,
                "round-trip error too large for #{rgb:06X}: src={src:?} dst={dst:?} lch={lch:?}"
            );
        }
    }

    #[test]
    fn oklch_gamut_clipping_is_finite_and_preserves_l_and_h() {
        // Extreme out-of-gamut inputs including NaN/Inf, pure black, pure white, hyper-chroma.
        let edge_cases = [
            Oklch { l: 0.0, c: 0.5, h: 120.0 },
            Oklch { l: 1.0, c: 0.5, h: 240.0 },
            Oklch { l: f64::NAN, c: f64::INFINITY, h: f64::NEG_INFINITY },
            Oklch { l: 0.65, c: 0.45, h: 25.0 },
            Oklch { l: 0.72, c: 0.40, h: 145.0 },
            Oklch { l: 0.55, c: 0.40, h: 265.0 },
            Oklch { l: 0.85, c: 0.40, h: 95.0 },
        ];
        for case in edge_cases {
            let srgb = oklch_to_srgb_clipped(case);
            assert!(srgb.r.is_finite() && srgb.g.is_finite() && srgb.b.is_finite());
            assert!((0.0..=1.0).contains(&srgb.r));
            assert!((0.0..=1.0).contains(&srgb.g));
            assert!((0.0..=1.0).contains(&srgb.b));
            if case.l.is_finite() && case.l > 0.05 && case.l < 0.95 {
                let back = srgb.to_oklch();
                assert!(
                    (back.l - case.l).abs() < 2e-3,
                    "lightness drifted for {case:?}: got {back:?}"
                );
                if back.c > 0.01 {
                    let mut dh = (back.h - case.h.rem_euclid(360.0)).abs();
                    if dh > 180.0 {
                        dh = 360.0 - dh;
                    }
                    assert!(dh < 1.0, "hue shifted for {case:?}: got {back:?} (dh={dh})");
                }
            }
        }
    }

    #[test]
    fn apca_and_wcag_reference_points() {
        let white = Srgb::new(1.0, 1.0, 1.0);
        let black = Srgb::new(0.0, 0.0, 0.0);
        assert!((wcag_contrast(white, black) - 21.0).abs() < 1e-6);
        assert!((wcag_contrast(white, white) - 1.0).abs() < 1e-6);
        let lc_bow = apca_contrast(black, white);
        let lc_wob = apca_contrast(white, black);
        assert!(lc_bow > 100.0 && lc_bow < 109.0, "expected +106 Lc, got {lc_bow}");
        assert!(lc_wob < -100.0 && lc_wob > -110.0, "expected -108 Lc, got {lc_wob}");
        assert_eq!(apca_contrast(white, white), 0.0);
    }

    #[test]
    fn contrast_solver_enforces_legibility_across_all_presets_and_extremes() {
        let gfx_to_srgb = |c: Color| Srgb::new(c.r as f64, c.g as f64, c.b as f64);

        for material in ShellMaterial::ALL {
            let theme = ShellTheme::from_preset(material);
            for kind in [ShellSurfaceKind::Bar, ShellSurfaceKind::Flyout, ShellSurfaceKind::Files] {
                let pal = theme.resolve_surface_with_accent(kind, theme.accent_rgb);
                let surf = gfx_to_srgb(pal.surface);
                let card = gfx_to_srgb(pal.card);
                let text = gfx_to_srgb(pal.text);
                let muted = gfx_to_srgb(pal.muted);
                let accent = gfx_to_srgb(pal.accent);
                let on_accent = gfx_to_srgb(pal.on_accent);

                for bg in [surf, card] {
                    let lc = apca_contrast(text, bg).abs();
                    let wcag = wcag_contrast(text, bg);
                    assert!(
                        lc >= 60.0 && wcag >= 4.5,
                        "{material:?}/{kind:?}: text contrast too low (Lc={lc:.1}, WCAG={wcag:.2})"
                    );
                    let muted_wcag = wcag_contrast(muted, bg);
                    assert!(
                        muted_wcag >= 3.0,
                        "{material:?}/{kind:?}: muted contrast too low (WCAG={muted_wcag:.2})"
                    );
                }
                assert!(
                    apca_contrast(on_accent, accent).abs() >= 60.0 && wcag_contrast(on_accent, accent) >= 4.5,
                    "{material:?}/{kind:?}: on_accent contrast too low"
                );
            }
        }

        // Extreme user-supplied surface + accent colors: pure white, pure black, neon cyan, deep navy, mid-gray accent.
        for (extreme_bg, extreme_acc) in [
            (0xFFFFFFu32, 0x00FFFFu32),
            (0x000000, 0x808080),
            (0x00FFFF, 0x94A3B8),
            (0x040B24, 0x00FFFF),
        ] {
            let mut theme = ShellTheme::default();
            theme.bar_surface_rgb = extreme_bg;
            theme.accent_rgb = extreme_acc;
            let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, theme.accent_rgb);
            let surf = gfx_to_srgb(pal.surface);
            let text = gfx_to_srgb(pal.text);
            let muted = gfx_to_srgb(pal.muted);
            let accent = gfx_to_srgb(pal.accent);
            let on_accent = gfx_to_srgb(pal.on_accent);
            let lc = apca_contrast(text, surf).abs();
            let wcag = wcag_contrast(text, surf);
            assert!(
                lc >= 60.0 && wcag >= 4.5,
                "extreme #{extreme_bg:06X}: text contrast failed (Lc={lc:.1}, WCAG={wcag:.2})"
            );
            assert!(
                wcag_contrast(muted, surf) >= 3.0,
                "extreme #{extreme_bg:06X}: muted contrast failed"
            );
            assert!(
                apca_contrast(on_accent, accent).abs() >= 60.0 && wcag_contrast(on_accent, accent) >= 4.5,
                "extreme #{extreme_bg:06X}/acc #{extreme_acc:06X}: on_accent contrast failed"
            );
        }
    }

    #[test]
    fn saved_looks_crud_and_atomic_persistence() {
        let dir = std::env::temp_dir().join(format!("prisma-shell-theme-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(SHELL_THEME_FILE);

        let mut store = ShellThemeStore::default();
        let mut custom = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        custom.bar_opacity = 0.10; // should clamp to 0.35
        custom.blur_px = 99; // should clamp to 40
        custom.metrics.icon_size_dip = 64; // should clamp to 32

        store.create_look("  Glass Night  ", custom).unwrap();
        assert!(store.create_look("glass night", custom).is_err());
        assert!(store.apply_look("Glass Night"));
        assert!((store.active.bar_opacity - MIN_OPACITY).abs() < 1e-6);
        assert_eq!(store.active.blur_px, MAX_BLUR_PX);
        assert_eq!(store.active.metrics.icon_size_dip, MAX_ICON_SIZE_DIP);

        store.rename_look("Glass Night", "Midnight Glass").unwrap();
        assert_eq!(store.active_look.as_deref(), Some("Midnight Glass"));
        store.save_to(&path).unwrap();

        let loaded = ShellThemeStore::load_from(&path);
        assert_eq!(loaded, store.clone().sanitized());
        assert!(loaded.looks.iter().any(|l| l.name == "Midnight Glass"));

        let mut loaded = loaded;
        assert!(loaded.apply_look("Editorial Light"));
        assert_eq!(loaded.active.material, ShellMaterial::EditorialLight);
        assert!(loaded.delete_look("Midnight Glass"));
        assert!(loaded.looks.is_empty());

        // Mid-tone custom surfaces must keep card and card_hover distinct and monotonic.
        for mid_bg in [0x5E6470u32, 0xA8B0BCu32] {
            let mut theme = ShellTheme::default();
            theme.bar_surface_rgb = mid_bg;
            let pal = theme.resolve_surface_with_accent(ShellSurfaceKind::Bar, theme.accent_rgb);
            assert_ne!(pal.surface, pal.card, "mid-tone #{mid_bg:06X}: surface == card");
            assert_ne!(pal.card, pal.card_hover, "mid-tone #{mid_bg:06X}: card == card_hover");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_looks_unicode_case_folding_is_consistent() {
        let mut store = ShellThemeStore::default();
        let glass = ShellTheme::from_preset(ShellMaterial::LiquidGlass);
        store.create_look("Ébano", glass).unwrap();
        assert!(store.create_look("ébano", glass).is_err());
        assert!(store.apply_look("ébano"));
        assert_eq!(store.active_look.as_deref(), Some("Ébano"));
        store.rename_look("ébano", "Âmbar").unwrap();
        assert_eq!(store.active_look.as_deref(), Some("Âmbar"));
        assert!(store.delete_look("âmbar"));
        assert!(store.looks.is_empty());
    }

    #[test]
    fn dpi_metrics_scaling_matches_per_monitor_v2() {
        let m = ShellMetrics {
            bar_thickness_dip: 44,
            icon_size_dip: 22,
            tray_spacing_dip: 6,
            corner_radius_dip: 10,
        };
        assert_eq!(m.bar_thickness_px(96), 44);
        assert_eq!(m.bar_thickness_px(144), 66);
        assert_eq!(m.bar_thickness_px(192), 88);
        assert_eq!(m.icon_size_px(120), 28);
        assert_eq!(m.corner_radius_px(192), 20);
    }
}
