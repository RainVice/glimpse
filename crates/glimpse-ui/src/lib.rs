//! Lightweight Arke-inspired UI design system and native GPUI widget primitives for Glimpse.
//!
//! Built directly on `gpui-fast` with zero `gpui-kit` / `gpui-component` / `gpui-base`
//! overhead: ships only the exact 78 Lucide icons and 6 primitives (`Theme`, `Icon`, `Button`,
//! single-line IME `Input`, `Scrollbar`, `Splitter`, and window-wide `TextSelection`) used by
//! Glimpse's preview overlay, Plugin Manager, and Settings windows.

pub mod button;
pub mod icons;
pub mod scrollbar;
pub mod splitter;
pub mod text_input;
pub mod text_select;
pub mod theme;

pub use gpui;
pub use gpui::*;
pub use gpui_platform::application;

pub use button::{
    Button, ButtonCustomVariant, ButtonVariant, ButtonVariants, Disableable, Sizable,
};
pub use icons::{GlimpseIconAssets, Icon, IconName};
pub use scrollbar::Scrollbar;
pub use splitter::{
    ActivePaneResize, FrameStyle, PANEL_HEADER_HEIGHT, ResizeSide, WorkspacePane,
    render_framed_workspace,
};
pub use text_input::{Escape as InputEscape, Input, InputEvent, InputState};
pub use text_select::{
    TextSelection, TextSelectionHandle, TextSelectionProjection, TextSelectionRegistration,
    TextSelectionRun,
};
pub use theme::{
    ActiveTheme, Theme, ThemeMode, frame_root, keycap, panel_header, paper_surface,
    quick_look_shell,
};

/// Initializes Glimpse's GPUI globals (Arke theme palette, window-wide text selection store,
/// and single-line text input keybindings).
pub fn init(cx: &mut App) {
    theme::init(cx);
    text_select::init(cx);
    text_input::init(cx);
}
