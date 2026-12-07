use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical modifier bitmask packed into the upper 16 bits of [`HotkeySpec::to_win32_packed`].
pub const MOD_BIT_CTRL: u32 = 1 << 0;
pub const MOD_BIT_ALT: u32 = 1 << 1;
pub const MOD_BIT_SHIFT: u32 = 1 << 2;
pub const MOD_BIT_META: u32 = 1 << 3;

/// Platform-independent modifier set for a shortcut binding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl HotkeyModifiers {
    pub const fn is_empty(self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.meta
    }

    pub const fn has_primary_or_alt(self) -> bool {
        self.ctrl || self.alt || self.meta
    }

    pub const fn to_bits(self) -> u32 {
        let mut bits = 0u32;
        if self.ctrl {
            bits |= MOD_BIT_CTRL;
        }
        if self.alt {
            bits |= MOD_BIT_ALT;
        }
        if self.shift {
            bits |= MOD_BIT_SHIFT;
        }
        if self.meta {
            bits |= MOD_BIT_META;
        }
        bits
    }
}

/// Normalized keyboard shortcut specification (1:1 aligned with GPUI `KeyBinding` syntax).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub modifiers: HotkeyModifiers,
    /// Canonical lowercase GPUI key name (e.g. `"space"`, `"enter"`, `"f11"`, `"="`, `"-"`).
    pub key: String,
}

impl HotkeySpec {
    /// Parses a GPUI-style keystroke string such as `"space"`, `"ctrl-shift-p"`, `"alt-space"`,
    /// `"cmd-="`, or `"f11"` into a validated [`HotkeySpec`].
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }

        // Preserve trailing literal `"-"` key (e.g. `"ctrl--"` or `"-"`) before splitting on `'-'`.
        let (prefix, explicit_minus) = if trimmed == "-" {
            ("", true)
        } else if let Some(rest) = trimmed.strip_suffix("--") {
            (rest, true)
        } else {
            (trimmed.as_str(), false)
        };

        let mut modifiers = HotkeyModifiers::default();

        let key = if explicit_minus {
            if !prefix.is_empty() {
                for tok in prefix.split('-') {
                    apply_modifier(&mut modifiers, tok)?;
                }
            }
            "-".to_string()
        } else {
            let parts: Vec<&str> = prefix.split('-').collect();
            if parts.is_empty() {
                return None;
            }
            for &tok in &parts[..parts.len() - 1] {
                apply_modifier(&mut modifiers, tok)?;
            }
            let last = parts[parts.len() - 1];
            normalize_key_name(last)?
        };

        Some(Self { modifiers, key })
    }

    /// Formats this binding in canonical GPUI `KeyBinding` syntax (e.g. `"ctrl-shift-p"`, `"ctrl--"`).
    pub fn to_gpui_keystroke(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.modifiers.ctrl {
            parts.push("ctrl");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.shift {
            parts.push("shift");
        }
        if self.modifiers.meta {
            #[cfg(target_os = "macos")]
            parts.push("cmd");
            #[cfg(not(target_os = "macos"))]
            parts.push("super");
        }
        parts.push(&self.key);
        parts.join("-")
    }

    /// Formats this binding as a clean human-readable label for tooltips and the Settings UI.
    pub fn display_label(&self) -> String {
        #[cfg(target_os = "macos")]
        {
            let mut out = String::new();
            if self.modifiers.ctrl {
                out.push('⌃');
            }
            if self.modifiers.alt {
                out.push('⌥');
            }
            if self.modifiers.shift {
                out.push('⇧');
            }
            if self.modifiers.meta {
                out.push('⌘');
            }
            out.push_str(&pretty_key_name(&self.key));
            out
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut parts: Vec<String> = Vec::with_capacity(5);
            if self.modifiers.ctrl {
                parts.push("Ctrl".to_string());
            }
            if self.modifiers.alt {
                parts.push("Alt".to_string());
            }
            if self.modifiers.shift {
                parts.push("Shift".to_string());
            }
            if self.modifiers.meta {
                parts.push("Win".to_string());
            }
            parts.push(pretty_key_name(&self.key));
            parts.join(" + ")
        }
    }

    /// Packs `(mod_bits << 16) | win32_vk` for lock-free `< 30µs` matching in `WH_KEYBOARD_LL`.
    /// Returns `None` if the key does not map to a standard Win32 virtual key code.
    pub fn to_win32_packed(&self) -> Option<u32> {
        let vk = key_to_win32_vk(&self.key)?;
        Some((self.modifiers.to_bits() << 16) | u32::from(vk))
    }
}

impl fmt::Display for HotkeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_label())
    }
}

fn apply_modifier(mods: &mut HotkeyModifiers, tok: &str) -> Option<()> {
    match tok {
        "ctrl" | "control" => mods.ctrl = true,
        "alt" | "opt" | "option" => mods.alt = true,
        "shift" => mods.shift = true,
        "cmd" | "meta" | "super" | "win" | "secondary" => mods.meta = true,
        _ => return None,
    }
    Some(())
}

/// Normalizes supported key names to canonical GPUI lowercase identifiers.
pub fn normalize_key_name(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    match lower.as_str() {
        " " | "space" | "spacebar" => Some("space".to_string()),
        "enter" | "return" => Some("enter".to_string()),
        "tab" => Some("tab".to_string()),
        "escape" | "esc" => Some("escape".to_string()),
        "backspace" => Some("backspace".to_string()),
        "delete" | "del" => Some("delete".to_string()),
        "left" | "arrowleft" => Some("left".to_string()),
        "right" | "arrowright" => Some("right".to_string()),
        "up" | "arrowup" => Some("up".to_string()),
        "down" | "arrowdown" => Some("down".to_string()),
        "home" | "end" | "pageup" | "pagedown" | "insert" => Some(lower),
        "=" | "+" | "equal" | "plus" => Some("=".to_string()),
        "-" | "minus" => Some("-".to_string()),
        "[" | "]" | "\\" | ";" | "'" | "," | "." | "/" | "`" => Some(lower),
        // Reject lone modifier keys as primary keys
        "ctrl" | "control" | "alt" | "option" | "shift" | "cmd" | "meta" | "super" | "win" => None,
        other => {
            if other.len() == 1 {
                let b = other.as_bytes()[0];
                if b.is_ascii_alphanumeric() {
                    return Some(other.to_string());
                }
            }
            if let Some(num) = other.strip_prefix('f')
                && let Ok(n) = num.parse::<u8>()
                && (1..=24).contains(&n)
            {
                return Some(format!("f{n}"));
            }
            None
        }
    }
}

fn pretty_key_name(key: &str) -> String {
    match key {
        "space" => "Space".to_string(),
        "enter" => "Enter".to_string(),
        "tab" => "Tab".to_string(),
        "escape" => "Esc".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" => "Delete".to_string(),
        "left" => "←".to_string(),
        "right" => "→".to_string(),
        "up" => "↑".to_string(),
        "down" => "↓".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "insert" => "Insert".to_string(),
        other if other.starts_with('f') && other.len() >= 2 => other.to_ascii_uppercase(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => other.to_string(),
    }
}

fn key_to_win32_vk(key: &str) -> Option<u16> {
    match key {
        "space" => Some(0x20),
        "enter" => Some(0x0D),
        "tab" => Some(0x09),
        "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "delete" => Some(0x2E),
        "insert" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "=" => Some(0xBB),  // VK_OEM_PLUS
        "-" => Some(0xBD),  // VK_OEM_MINUS
        "[" => Some(0xDB),  // VK_OEM_4
        "]" => Some(0xDD),  // VK_OEM_6
        "\\" => Some(0xDC), // VK_OEM_5
        ";" => Some(0xBA),  // VK_OEM_1
        "'" => Some(0xDE),  // VK_OEM_7
        "," => Some(0xBC),  // VK_OEM_COMMA
        "." => Some(0xBE),  // VK_OEM_PERIOD
        "/" => Some(0xBF),  // VK_OEM_2
        "`" => Some(0xC0),  // VK_OEM_3
        other => {
            if other.len() == 1 {
                let b = other.as_bytes()[0];
                if b.is_ascii_digit() {
                    return Some(u16::from(b)); // 0x30..=0x39
                }
                if b.is_ascii_lowercase() {
                    return Some(u16::from(b.to_ascii_uppercase())); // 0x41..=0x5A
                }
            }
            if let Some(num) = other.strip_prefix('f')
                && let Ok(n) = num.parse::<u16>()
                && (1..=24).contains(&n)
            {
                return Some(0x6F + n); // VK_F1 (0x70) .. VK_F24 (0x87)
            }
            None
        }
    }
}

/// All customizable shortcut slots exposed in the Settings page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeySlot {
    GlobalPreview,
    ToggleSearch,
    GoToLine,
    ToggleInspector,
    TogglePin,
    ToggleTopmost,
    ToggleFullscreen,
    OpenDefault,
    ToggleWordWrap,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl HotkeySlot {
    /// Ordered list of in-window shortcut slots displayed in Settings.
    pub const VIEWER_SLOTS: [Self; 11] = [
        Self::ToggleSearch,
        Self::GoToLine,
        Self::ToggleInspector,
        Self::TogglePin,
        Self::ToggleTopmost,
        Self::ToggleFullscreen,
        Self::OpenDefault,
        Self::ToggleWordWrap,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
    ];

    /// All slots including the global trigger hotkey.
    pub const ALL_SLOTS: [Self; 12] = [
        Self::GlobalPreview,
        Self::ToggleSearch,
        Self::GoToLine,
        Self::ToggleInspector,
        Self::TogglePin,
        Self::ToggleTopmost,
        Self::ToggleFullscreen,
        Self::OpenDefault,
        Self::ToggleWordWrap,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
    ];
}

/// Validation failure returned when a user tries to record an unsafe or reserved keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyValidationError {
    /// Reserved system/muscle-memory binding (`Esc`, `←/→/↑/↓`, `Ctrl/Cmd+C`, `Ctrl/Cmd+A`).
    Reserved,
    /// Bare printable key without `Ctrl`/`Alt`/`Cmd` modifier (would interfere with typing/search).
    NeedsModifier,
}

/// Validates whether `spec` can safely be bound to `slot`.
pub fn validate_for_slot(slot: HotkeySlot, spec: &HotkeySpec) -> Result<(), HotkeyValidationError> {
    let m = spec.modifiers;
    let k = spec.key.as_str();

    // Bare Escape / Arrow keys are permanently reserved for dismiss & file navigation.
    if m.is_empty() && matches!(k, "escape" | "left" | "right" | "up" | "down") {
        return Err(HotkeyValidationError::Reserved);
    }

    // Standard Copy / Select-All must never be hijacked.
    #[cfg(target_os = "macos")]
    let is_copy_or_select_all = m.meta && !m.ctrl && !m.alt && !m.shift && matches!(k, "c" | "a");
    #[cfg(not(target_os = "macos"))]
    let is_copy_or_select_all = m.ctrl && !m.meta && !m.alt && !m.shift && matches!(k, "c" | "a");
    if is_copy_or_select_all {
        return Err(HotkeyValidationError::Reserved);
    }

    // Allow non-typing single keys (`space`, `enter`, `tab`, `f1`..`f24`) without modifiers.
    // All printable characters require Ctrl/Alt/Cmd so normal typing never misfires.
    let is_non_typing_key = matches!(k, "space" | "enter" | "tab")
        || (k.starts_with('f') && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)));

    if !m.has_primary_or_alt() && !is_non_typing_key {
        return Err(HotkeyValidationError::NeedsModifier);
    }

    // Global trigger key should not steal bare Enter/Tab in File Explorer.
    if slot == HotkeySlot::GlobalPreview && m.is_empty() && matches!(k, "enter" | "tab") {
        return Err(HotkeyValidationError::Reserved);
    }

    Ok(())
}

/// Persisted keyboard shortcut preferences stored under `[hotkeys]` in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyConfig {
    /// Global trigger hotkey (`None` disables the OS global preview trigger hook).
    #[serde(default = "default_global_preview_hotkey")]
    pub global_preview: Option<String>,
    #[serde(default = "default_toggle_search")]
    pub toggle_search: String,
    #[serde(default = "default_goto_line")]
    pub goto_line: String,
    #[serde(default = "default_toggle_inspector")]
    pub toggle_inspector: String,
    #[serde(default = "default_toggle_pin")]
    pub toggle_pin: String,
    #[serde(default = "default_toggle_topmost")]
    pub toggle_topmost: String,
    #[serde(default = "default_toggle_fullscreen")]
    pub toggle_fullscreen: String,
    #[serde(default = "default_open_default")]
    pub open_default: String,
    #[serde(default = "default_toggle_word_wrap")]
    pub toggle_word_wrap: String,
    #[serde(default = "default_zoom_in")]
    pub zoom_in: String,
    #[serde(default = "default_zoom_out")]
    pub zoom_out: String,
    #[serde(default = "default_zoom_reset")]
    pub zoom_reset: String,
}

#[cfg(target_os = "macos")]
fn default_global_preview_hotkey() -> Option<String> {
    Some("alt-space".to_string())
}

#[cfg(not(target_os = "macos"))]
fn default_global_preview_hotkey() -> Option<String> {
    Some("space".to_string())
}

#[cfg(target_os = "macos")]
fn default_toggle_search() -> String {
    "cmd-f".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_toggle_search() -> String {
    "ctrl-f".to_string()
}

#[cfg(target_os = "macos")]
fn default_goto_line() -> String {
    "cmd-g".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_goto_line() -> String {
    "ctrl-g".to_string()
}

#[cfg(target_os = "macos")]
fn default_toggle_inspector() -> String {
    "cmd-i".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_toggle_inspector() -> String {
    "ctrl-i".to_string()
}

#[cfg(target_os = "macos")]
fn default_toggle_pin() -> String {
    "cmd-p".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_toggle_pin() -> String {
    "ctrl-p".to_string()
}

#[cfg(target_os = "macos")]
fn default_toggle_topmost() -> String {
    "cmd-t".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_toggle_topmost() -> String {
    "ctrl-t".to_string()
}

#[cfg(target_os = "macos")]
fn default_toggle_fullscreen() -> String {
    "ctrl-cmd-f".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_toggle_fullscreen() -> String {
    "f11".to_string()
}

fn default_open_default() -> String {
    "enter".to_string()
}

fn default_toggle_word_wrap() -> String {
    "alt-z".to_string()
}

#[cfg(target_os = "macos")]
fn default_zoom_in() -> String {
    "cmd-=".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_zoom_in() -> String {
    "ctrl-=".to_string()
}

#[cfg(target_os = "macos")]
fn default_zoom_out() -> String {
    "cmd--".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_zoom_out() -> String {
    "ctrl--".to_string()
}

#[cfg(target_os = "macos")]
fn default_zoom_reset() -> String {
    "cmd-0".to_string()
}
#[cfg(not(target_os = "macos"))]
fn default_zoom_reset() -> String {
    "ctrl-0".to_string()
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            global_preview: default_global_preview_hotkey(),
            toggle_search: default_toggle_search(),
            goto_line: default_goto_line(),
            toggle_inspector: default_toggle_inspector(),
            toggle_pin: default_toggle_pin(),
            toggle_topmost: default_toggle_topmost(),
            toggle_fullscreen: default_toggle_fullscreen(),
            open_default: default_open_default(),
            toggle_word_wrap: default_toggle_word_wrap(),
            zoom_in: default_zoom_in(),
            zoom_out: default_zoom_out(),
            zoom_reset: default_zoom_reset(),
        }
    }
}

impl HotkeyConfig {
    /// Returns the raw configured string for `slot` (`None` only when `GlobalPreview` is cleared).
    pub fn raw_for(&self, slot: HotkeySlot) -> Option<&str> {
        match slot {
            HotkeySlot::GlobalPreview => self.global_preview.as_deref(),
            HotkeySlot::ToggleSearch => Some(&self.toggle_search),
            HotkeySlot::GoToLine => Some(&self.goto_line),
            HotkeySlot::ToggleInspector => Some(&self.toggle_inspector),
            HotkeySlot::TogglePin => Some(&self.toggle_pin),
            HotkeySlot::ToggleTopmost => Some(&self.toggle_topmost),
            HotkeySlot::ToggleFullscreen => Some(&self.toggle_fullscreen),
            HotkeySlot::OpenDefault => Some(&self.open_default),
            HotkeySlot::ToggleWordWrap => Some(&self.toggle_word_wrap),
            HotkeySlot::ZoomIn => Some(&self.zoom_in),
            HotkeySlot::ZoomOut => Some(&self.zoom_out),
            HotkeySlot::ZoomReset => Some(&self.zoom_reset),
        }
    }

    /// Parses the binding for `slot`, falling back to the platform default if corrupted on disk
    /// (except `GlobalPreview = None`, which explicitly disables the global hook).
    pub fn parsed(&self, slot: HotkeySlot) -> Option<HotkeySpec> {
        match slot {
            HotkeySlot::GlobalPreview => self.global_preview.as_deref().and_then(HotkeySpec::parse),
            other => self
                .raw_for(other)
                .and_then(HotkeySpec::parse)
                .or_else(|| Self::default().raw_for(other).and_then(HotkeySpec::parse)),
        }
    }

    /// Convenience alias for resolving the active global trigger shortcut.
    pub fn parsed_global_preview(&self) -> Option<HotkeySpec> {
        self.parsed(HotkeySlot::GlobalPreview)
    }

    /// Human-readable label for `slot` (empty string when `GlobalPreview` is disabled).
    pub fn display_for(&self, slot: HotkeySlot) -> String {
        self.parsed(slot)
            .map(|s| s.display_label())
            .unwrap_or_default()
    }

    /// Updates `slot` to `spec` (`None` is allowed for `GlobalPreview` to disable it).
    pub fn set(&mut self, slot: HotkeySlot, spec: Option<&HotkeySpec>) {
        let formatted = spec.map(HotkeySpec::to_gpui_keystroke);
        match slot {
            HotkeySlot::GlobalPreview => self.global_preview = formatted,
            HotkeySlot::ToggleSearch => {
                if let Some(s) = formatted {
                    self.toggle_search = s;
                }
            }
            HotkeySlot::GoToLine => {
                if let Some(s) = formatted {
                    self.goto_line = s;
                }
            }
            HotkeySlot::ToggleInspector => {
                if let Some(s) = formatted {
                    self.toggle_inspector = s;
                }
            }
            HotkeySlot::TogglePin => {
                if let Some(s) = formatted {
                    self.toggle_pin = s;
                }
            }
            HotkeySlot::ToggleTopmost => {
                if let Some(s) = formatted {
                    self.toggle_topmost = s;
                }
            }
            HotkeySlot::ToggleFullscreen => {
                if let Some(s) = formatted {
                    self.toggle_fullscreen = s;
                }
            }
            HotkeySlot::OpenDefault => {
                if let Some(s) = formatted {
                    self.open_default = s;
                }
            }
            HotkeySlot::ToggleWordWrap => {
                if let Some(s) = formatted {
                    self.toggle_word_wrap = s;
                }
            }
            HotkeySlot::ZoomIn => {
                if let Some(s) = formatted {
                    self.zoom_in = s;
                }
            }
            HotkeySlot::ZoomOut => {
                if let Some(s) = formatted {
                    self.zoom_out = s;
                }
            }
            HotkeySlot::ZoomReset => {
                if let Some(s) = formatted {
                    self.zoom_reset = s;
                }
            }
        }
    }

    /// Resets a single `slot` back to its platform default.
    pub fn reset_slot(&mut self, slot: HotkeySlot) {
        let def = Self::default();
        let spec = def.parsed(slot);
        self.set(slot, spec.as_ref());
    }

    /// Returns `true` if `slot` differs from its platform default.
    pub fn is_modified(&self, slot: HotkeySlot) -> bool {
        self.parsed(slot) != Self::default().parsed(slot)
    }

    /// Checks whether `spec` conflicts with any other slot in this configuration.
    pub fn find_conflict(&self, slot: HotkeySlot, spec: &HotkeySpec) -> Option<HotkeySlot> {
        for other in HotkeySlot::ALL_SLOTS {
            if other == slot {
                continue;
            }
            if self.parsed(other).as_ref() == Some(spec) {
                return Some(other);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips_standard_and_minus_shortcuts() {
        for raw in [
            "space",
            "f11",
            "ctrl-f",
            "ctrl-shift-p",
            "alt-space",
            "ctrl-=",
            "ctrl--",
        ] {
            let spec = HotkeySpec::parse(raw).unwrap_or_else(|| panic!("failed to parse {raw}"));
            let encoded = spec.to_gpui_keystroke();
            assert_eq!(HotkeySpec::parse(&encoded), Some(spec));
        }

        let minus = HotkeySpec::parse("ctrl--").unwrap();
        assert!(minus.modifiers.ctrl);
        assert_eq!(minus.key, "-");
        assert_eq!(minus.to_gpui_keystroke(), "ctrl--");
    }

    #[test]
    fn packs_win32_vk_and_modifiers_accurately() {
        let space = HotkeySpec::parse("space").unwrap();
        assert_eq!(space.to_win32_packed(), Some(0x20));

        let alt_space = HotkeySpec::parse("alt-space").unwrap();
        assert_eq!(
            alt_space.to_win32_packed(),
            Some((MOD_BIT_ALT << 16) | 0x20)
        );

        let ctrl_shift_p = HotkeySpec::parse("ctrl-shift-p").unwrap();
        assert_eq!(
            ctrl_shift_p.to_win32_packed(),
            Some(((MOD_BIT_CTRL | MOD_BIT_SHIFT) << 16) | u32::from(b'P'))
        );

        let f11 = HotkeySpec::parse("f11").unwrap();
        assert_eq!(f11.to_win32_packed(), Some(0x7A));
    }

    #[test]
    fn rejects_reserved_and_unmodified_typing_keys() {
        let esc = HotkeySpec::parse("escape").unwrap();
        assert_eq!(
            validate_for_slot(HotkeySlot::TogglePin, &esc),
            Err(HotkeyValidationError::Reserved)
        );

        let bare_a = HotkeySpec::parse("a").unwrap();
        assert_eq!(
            validate_for_slot(HotkeySlot::TogglePin, &bare_a),
            Err(HotkeyValidationError::NeedsModifier)
        );

        let bare_enter = HotkeySpec::parse("enter").unwrap();
        assert_eq!(
            validate_for_slot(HotkeySlot::GlobalPreview, &bare_enter),
            Err(HotkeyValidationError::Reserved)
        );
        assert!(validate_for_slot(HotkeySlot::OpenDefault, &bare_enter).is_ok());

        let f11 = HotkeySpec::parse("f11").unwrap();
        assert!(validate_for_slot(HotkeySlot::ToggleFullscreen, &f11).is_ok());
    }

    #[test]
    fn detects_conflicts_and_allows_disabling_global_hotkey() {
        let mut cfg = HotkeyConfig::default();
        let search = cfg.parsed(HotkeySlot::ToggleSearch).unwrap();
        assert_eq!(
            cfg.find_conflict(HotkeySlot::TogglePin, &search),
            Some(HotkeySlot::ToggleSearch)
        );
        assert_eq!(cfg.find_conflict(HotkeySlot::ToggleSearch, &search), None);

        cfg.set(HotkeySlot::GlobalPreview, None);
        assert_eq!(cfg.parsed_global_preview(), None);
        assert!(cfg.is_modified(HotkeySlot::GlobalPreview));
        cfg.reset_slot(HotkeySlot::GlobalPreview);
        assert!(!cfg.is_modified(HotkeySlot::GlobalPreview));
    }
}
