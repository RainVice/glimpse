//! Arke-inspired Frame + Surface/Paper design tokens and theme system.
//!
//! Implements 3 calibrated neutral palettes (`Light`, `Dark`, `Gray`) with:
//! - Semantic opacity scales derived from `ink` (`muted`, `subtle`, `disabled`, `line`, `wash`)
//! - Restrained warm ember `signal` accent (customizable via `AppConfig::accent_color`)
//! - Native platform fonts (`Segoe UI Variable Text` / `Cascadia Mono` on Windows,
//!   `.AppleSystemUIFont` / `SF Mono` on macOS) + OpenType `tnum` tabular figures
//! - Density (`Compact` / `Standard` / `Comfortable`) and UI scale (`85%`..`130%`)

use std::sync::{Arc, LazyLock};

use glimpse_core::{AppConfig, ThemePreference, UiDensity};
use gpui::*;

/// Shared OpenType tabular-figures (`tnum`) feature list so numbers align cleanly in tables,
/// line numbers, badges, and status bars without per-frame heap allocations.
pub fn tabular_font_features() -> FontFeatures {
    static TNUM: LazyLock<Arc<Vec<(String, u32)>>> =
        LazyLock::new(|| Arc::new(vec![("tnum".to_string(), 1)]));
    FontFeatures(Arc::clone(&TNUM))
}

/// Active resolved theme mode (System resolves to `Light` or `Dark`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    Gray,
}

impl ThemeMode {
    pub fn is_dark(self) -> bool {
        !matches!(self, Self::Light)
    }

    pub fn from_preference(pref: ThemePreference, appearance: WindowAppearance) -> Self {
        match pref {
            ThemePreference::System => match appearance {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            },
            ThemePreference::Light => Self::Light,
            ThemePreference::Dark => Self::Dark,
            ThemePreference::Gray => Self::Gray,
        }
    }
}

/// Native UI sans-serif family for the current OS.
pub fn default_ui_font_family() -> SharedString {
    #[cfg(target_os = "macos")]
    {
        SharedString::from(".AppleSystemUIFont")
    }
    #[cfg(target_os = "windows")]
    {
        SharedString::from("Segoe UI Variable Text")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        SharedString::from("Inter")
    }
}

/// Native monospace family for code, paths, tables, and keycaps.
pub fn default_mono_font_family() -> SharedString {
    #[cfg(target_os = "macos")]
    {
        SharedString::from("SF Mono")
    }
    #[cfg(target_os = "windows")]
    {
        SharedString::from("Cascadia Mono")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        SharedString::from("JetBrains Mono")
    }
}

/// Parses a `#RRGGBB` hex string into GPUI `Hsla`.
pub fn parse_hex_color(raw: &str) -> Option<Hsla> {
    let trimmed = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if trimmed.len() != 6 {
        return None;
    }
    let val = u32::from_str_radix(trimmed, 16).ok()?;
    Some(Hsla::from(rgb(val)))
}

/// Global design token set for the active Arke theme.
#[derive(Debug, Clone)]
pub struct Theme {
    pub mode: ThemeMode,
    pub density: UiDensity,
    pub scale_pct: u32,

    // ── Arke core semantic palette ────────────────────────────────────────────
    /// Outer window frame / sidebar rail / backdrop tint.
    pub ground: Hsla,
    /// Primary content paper / preview stage surface.
    pub surface: Hsla,
    /// Elevated overlay surface (popover, tooltip, modal, floating action bar).
    pub overlay: Hsla,
    /// Primary text ink.
    pub ink: Hsla,
    /// Secondary body ink (~77% opacity).
    pub muted: Hsla,
    /// Tertiary label / caption ink (~60% opacity).
    pub subtle: Hsla,
    /// Disabled control ink (~35% opacity).
    pub disabled: Hsla,
    /// Subtle hairline border (~9% ink).
    pub line: Hsla,
    /// Emphasized divider / focus border (~18% ink).
    pub line_strong: Hsla,
    /// Gentle hover wash (~4.5% ink).
    pub wash: Hsla,
    /// Pressed / active neutral wash (~8.5% ink).
    pub wash_strong: Hsla,
    /// Warm ember primary accent (or user-configured custom accent).
    pub signal: Hsla,
    /// Soft translucent accent wash for active pills / selected tabs.
    pub signal_wash: Hsla,
    /// High-contrast foreground rendered on top of solid `signal`.
    pub on_signal: Hsla,
    /// Semantic positive status color.
    pub ok: Hsla,
    /// Semantic warning color.
    pub warning: Hsla,
    /// Semantic destructive / error color.
    pub danger: Hsla,
    /// Soft tinted destructive background.
    pub danger_surface: Hsla,

    // ── Ergonomic aliases matching GPUI conventions ───────────────────────────
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    pub secondary: Hsla,
    pub popover: Hsla,
    pub accent: Hsla,
    pub selection: Hsla,
    pub ui_font_family: SharedString,
    pub mono_font_family: SharedString,
}

impl Global for Theme {}

impl Default for Theme {
    fn default() -> Self {
        Self::from_mode(ThemeMode::Dark, UiDensity::Standard, 100, None)
    }
}

impl Theme {
    pub fn from_mode(
        mode: ThemeMode,
        density: UiDensity,
        scale_pct: u32,
        custom_accent: Option<&str>,
    ) -> Self {
        let (ground, surface, overlay, ink, default_signal, ok, warning, danger) = match mode {
            ThemeMode::Light => (
                Hsla::from(rgb(0xF3F3F3)).opacity(0.92),
                Hsla::from(rgb(0xFBFBFB)),
                Hsla::from(rgb(0xFFFFFF)),
                Hsla::from(rgb(0x1B1B1B)),
                Hsla::from(rgb(0xC2410C)),
                Hsla::from(rgb(0x15803D)),
                Hsla::from(rgb(0xB45309)),
                Hsla::from(rgb(0xDC2626)),
            ),
            ThemeMode::Dark => (
                Hsla::from(rgb(0x101012)).opacity(0.92),
                Hsla::from(rgb(0x18191B)),
                Hsla::from(rgb(0x222326)),
                Hsla::from(rgb(0xCDD0D5)),
                Hsla::from(rgb(0xFB923C)),
                Hsla::from(rgb(0x4ADE80)),
                Hsla::from(rgb(0xFBBF24)),
                Hsla::from(rgb(0xF87171)),
            ),
            ThemeMode::Gray => (
                Hsla::from(rgb(0x1C1C1C)).opacity(0.94),
                Hsla::from(rgb(0x272727)),
                Hsla::from(rgb(0x323234)),
                Hsla::from(rgb(0xF0F0F0)),
                Hsla::from(rgb(0xFB923C)),
                Hsla::from(rgb(0x4ADE80)),
                Hsla::from(rgb(0xFBBF24)),
                Hsla::from(rgb(0xF87171)),
            ),
        };

        let is_dark = mode.is_dark();
        let signal = custom_accent
            .and_then(parse_hex_color)
            .unwrap_or(default_signal);
        let on_signal = if signal.l > 0.62 {
            Hsla::from(rgb(0x141416))
        } else {
            Hsla::from(rgb(0xFFFFFF))
        };

        let muted = ink.opacity(if is_dark { 0.78 } else { 0.77 });
        let subtle = ink.opacity(if is_dark { 0.62 } else { 0.58 });
        let disabled = ink.opacity(if is_dark { 0.36 } else { 0.34 });
        let line = ink.opacity(if is_dark { 0.09 } else { 0.085 });
        let line_strong = ink.opacity(if is_dark { 0.20 } else { 0.16 });
        let wash = ink.opacity(if is_dark { 0.055 } else { 0.045 });
        let wash_strong = ink.opacity(if is_dark { 0.10 } else { 0.085 });
        let signal_wash = signal.opacity(if is_dark { 0.16 } else { 0.12 });
        let danger_surface = danger.opacity(if is_dark { 0.18 } else { 0.11 });
        let selection = signal.opacity(if is_dark { 0.28 } else { 0.22 });

        let secondary = if is_dark {
            Hsla::from(rgb(0x26272B))
        } else {
            Hsla::from(rgb(0xEAECEF))
        };

        Self {
            mode,
            density,
            scale_pct: scale_pct.clamp(85, 130),
            ground,
            surface,
            overlay,
            ink,
            muted,
            subtle,
            disabled,
            line,
            line_strong,
            wash,
            wash_strong,
            signal,
            signal_wash,
            on_signal,
            ok,
            warning,
            danger,
            danger_surface,
            background: surface,
            foreground: ink,
            muted_foreground: subtle,
            border: line_strong,
            secondary,
            popover: overlay,
            accent: signal,
            selection,
            ui_font_family: default_ui_font_family(),
            mono_font_family: default_mono_font_family(),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.mode.is_dark()
    }

    /// Scales a logical pixel measurement by `ui_scale` (`85%`..`130%`).
    pub fn s(&self, base_px: f32) -> Pixels {
        px((base_px * self.scale_pct as f32 / 100.0).round())
    }

    /// Density-scaled outer inset gap for Frame + Paper tool windows (`2` / `4` / `8`).
    pub fn paper_gap(&self) -> Pixels {
        let base = match self.density {
            UiDensity::Compact => 2.0,
            UiDensity::Standard => 4.0,
            UiDensity::Comfortable => 8.0,
        };
        self.s(base)
    }

    /// Density-scaled Paper corner radius (`6` / `8` / `10`).
    pub fn paper_radius(&self) -> Pixels {
        let base = match self.density {
            UiDensity::Compact => 6.0,
            UiDensity::Standard => 8.0,
            UiDensity::Comfortable => 10.0,
        };
        self.s(base)
    }

    /// Unified top titlebar height (`40` / `42` / `46`).
    pub fn bar_height(&self) -> Pixels {
        let base = match self.density {
            UiDensity::Compact => 38.0,
            UiDensity::Standard => 42.0,
            UiDensity::Comfortable => 46.0,
        };
        self.s(base)
    }

    /// Unified sub-panel header height (`30` / `32` / `34`).
    pub fn panel_header_height(&self) -> Pixels {
        let base = match self.density {
            UiDensity::Compact => 30.0,
            UiDensity::Standard => 32.0,
            UiDensity::Comfortable => 34.0,
        };
        self.s(base)
    }

    /// Updates the global theme directly from `AppConfig` and window appearance.
    pub fn apply_config(cfg: &AppConfig, appearance: WindowAppearance, cx: &mut App) {
        let mode = ThemeMode::from_preference(cfg.theme, appearance);
        let theme = Self::from_mode(mode, cfg.density, cfg.ui_scale, cfg.accent_color.as_deref());
        cx.set_global(theme);
    }

    /// Updates only the resolved mode while keeping existing density, scale, and custom accent.
    pub fn set_mode(mode: ThemeMode, cx: &mut App) {
        let (density, scale_pct) = cx
            .try_global::<Theme>()
            .map(|t| (t.density, t.scale_pct))
            .unwrap_or((UiDensity::Standard, 100));
        let cfg = AppConfig::load();
        cx.set_global(Self::from_mode(
            mode,
            density,
            scale_pct,
            cfg.accent_color.as_deref(),
        ));
    }
}

/// Ergonomic theme accessor on `App` / `Context`.
pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

pub(crate) fn init(cx: &mut App) {
    if !cx.has_global::<Theme>() {
        let cfg = AppConfig::load();
        Theme::apply_config(&cfg, cx.window_appearance(), cx);
    }
}

/// Outer Arke Frame container used by tool windows (Plugin Manager / Settings).
/// Translucent `ground` backdrop allowing OS Mica/Vibrancy to breathe through the sidebar rail.
pub fn frame_root(cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .size_full()
        .font_family(t.ui_font_family.clone())
        .bg(t.ground)
        .text_color(t.ink)
}

/// Elevated Arke Paper container used for the primary content area in Frame + Paper windows.
pub fn paper_surface(cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .rounded(t.paper_radius())
        .bg(t.surface)
        .border_1()
        .border_color(t.line)
        .overflow_hidden()
}

/// Unified Arke Quick Look shell — single flush surface with hairline internal dividers
/// (zero floating islands, zero outer canvas gaps).
pub fn quick_look_shell(cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .size_full()
        .font_family(t.ui_font_family.clone())
        .bg(t.surface)
        .text_color(t.ink)
        .overflow_hidden()
}

/// Standardized hairline sub-panel header (`32px`) for TOC sidebars, split trees, and Inspector.
pub fn panel_header(cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .h(t.panel_header_height())
        .px_3()
        .gap_2()
        .flex_shrink_0()
        .bg(t.wash)
        .border_b_1()
        .border_color(t.line)
}

/// Compact Arke keyboard-shortcut badge (`Keycap`) used in status bars and shortcut hints.
pub fn keycap(label: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(t.wash)
        .border_1()
        .border_color(t.line_strong)
        .font_family(t.mono_font_family.clone())
        .text_size(px(10.5))
        .text_color(t.subtle)
        .whitespace_nowrap()
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn all_three_palettes_have_distinct_surface_and_readable_ink_contrast() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Gray] {
            let t = Theme::from_mode(mode, UiDensity::Standard, 100, None);
            let contrast = (t.ink.l - t.surface.l).abs();
            assert!(
                contrast > 0.55,
                "mode {mode:?} surface/ink lightness contrast too low: {contrast}"
            );
            assert!(t.scale_pct == 100);
        }
    }

    #[core::prelude::v1::test]
    fn custom_accent_hex_overrides_default_signal_safely() {
        let t = Theme::from_mode(ThemeMode::Dark, UiDensity::Compact, 110, Some("#3B82F6"));
        let expected = Hsla::from(rgb(0x3B82F6));
        assert!((t.signal.h - expected.h).abs() < 0.01);
        assert_eq!(t.paper_gap(), px(2.0));
        assert_eq!(t.scale_pct, 110);
        // Invalid hex falls back cleanly
        let fallback = Theme::from_mode(ThemeMode::Light, UiDensity::Standard, 50, Some("bad"));
        assert_eq!(fallback.scale_pct, 85);
        assert!((fallback.signal.h - Hsla::from(rgb(0xC2410C)).h).abs() < 0.01);
    }
}
