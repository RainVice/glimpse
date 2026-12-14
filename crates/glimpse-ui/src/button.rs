//! Arke-inspired restrained button primitives (`Ghost`, `Subtle`/`Secondary`, `Primary`, `Danger`, `Custom`).

use std::rc::Rc;

use gpui::*;

use crate::{
    icons::{Icon, IconName},
    theme::ActiveTheme,
};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Custom color override for active toggle pills and contextual accents.
#[derive(Clone, Copy)]
pub struct ButtonCustomVariant {
    pub color: Hsla,
    pub foreground: Hsla,
    pub hover: Hsla,
    pub hover_foreground: Hsla,
    pub active: Hsla,
    pub border: Option<Hsla>,
}

impl ButtonCustomVariant {
    pub fn new(cx: &App) -> Self {
        let t = cx.theme();
        Self {
            color: t.wash,
            foreground: t.ink,
            hover: t.wash_strong,
            hover_foreground: t.ink,
            active: t.wash_strong,
            border: None,
        }
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = color;
        self
    }

    pub fn foreground(mut self, fg: Hsla) -> Self {
        self.foreground = fg;
        self
    }

    pub fn hover(mut self, color: Hsla) -> Self {
        self.hover = color;
        self
    }

    pub fn hover_foreground(mut self, fg: Hsla) -> Self {
        self.hover_foreground = fg;
        self
    }

    pub fn active(mut self, color: Hsla) -> Self {
        self.active = color;
        self
    }

    pub fn border(mut self, color: Hsla) -> Self {
        self.border = Some(color);
        self
    }
}

/// Visual button variants calibrated to the Arke design language.
#[derive(Clone, Copy, Default)]
pub enum ButtonVariant {
    #[default]
    Ghost,
    Secondary,
    Primary,
    Danger,
    Custom(ButtonCustomVariant),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ControlSize {
    XSmall,
    Compact,
    Small,
    #[default]
    Medium,
}

/// Trait providing ergonomic variant selection on controls.
pub trait ButtonVariants: Sized {
    fn with_variant(self, variant: ButtonVariant) -> Self;
}

/// Trait providing ergonomic sizing modifiers on controls.
pub trait Sizable: Sized {
    fn xsmall(self) -> Self;
    fn compact(self) -> Self;
    fn small(self) -> Self;
}

/// Trait providing ergonomic disabled state on controls.
pub trait Disableable: Sized {
    fn disabled(self, disabled: bool) -> Self;
}

/// Native GPUI tooltip view rendered in Arke `overlay` chrome.
struct SimpleTooltip {
    text: SharedString,
}

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(t.overlay)
            .border_1()
            .border_color(t.line_strong)
            .shadow_md()
            .text_size(px(11.5))
            .text_color(t.ink)
            .whitespace_nowrap()
            .child(self.text.clone())
    }
}

/// Restrained Arke-style interactive button supporting icon, label, tooltip, and click handler.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    variant: ButtonVariant,
    size: ControlSize,
    icon: Option<IconName>,
    label: Option<SharedString>,
    tooltip: Option<SharedString>,
    disabled: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            variant: ButtonVariant::Ghost,
            size: ControlSize::Medium,
            icon: None,
            label: None,
            tooltip: None,
            disabled: false,
            on_click: None,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn tooltip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tip.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    pub fn compact(mut self) -> Self {
        self.size = ControlSize::Compact;
        self
    }
}

impl ButtonVariants for Button {
    fn with_variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }
}

impl Sizable for Button {
    fn xsmall(mut self) -> Self {
        self.size = ControlSize::XSmall;
        self
    }

    fn compact(mut self) -> Self {
        self.size = ControlSize::Compact;
        self
    }

    fn small(mut self) -> Self {
        self.size = ControlSize::Small;
        self
    }
}

impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let (bg, fg, hover_bg, hover_fg, active_bg, border_color) = match self.variant {
            ButtonVariant::Ghost => (
                Hsla::transparent_black(),
                t.muted,
                t.wash,
                t.ink,
                t.wash_strong,
                None,
            ),
            ButtonVariant::Secondary => (
                t.wash,
                t.ink,
                t.wash_strong,
                t.ink,
                t.wash_strong,
                Some(t.line),
            ),
            ButtonVariant::Primary => (
                t.signal,
                t.on_signal,
                t.signal.opacity(0.88),
                t.on_signal,
                t.signal.opacity(0.78),
                None,
            ),
            ButtonVariant::Danger => (
                t.danger_surface,
                t.danger,
                t.danger.opacity(0.24),
                t.danger,
                t.danger.opacity(0.32),
                Some(t.danger.opacity(0.28)),
            ),
            ButtonVariant::Custom(c) => (
                c.color,
                c.foreground,
                c.hover,
                c.hover_foreground,
                c.active,
                c.border,
            ),
        };

        let icon_only = self.icon.is_some() && self.label.is_none();
        let (height, pad_x, icon_px, font_px, radius) = match self.size {
            ControlSize::XSmall => (22.0, if icon_only { 4.0 } else { 6.0 }, 12.0, 11.0, 5.0),
            ControlSize::Compact => (26.0, if icon_only { 5.0 } else { 8.0 }, 14.0, 12.0, 6.0),
            ControlSize::Small => (28.0, if icon_only { 6.0 } else { 10.0 }, 14.0, 12.5, 6.0),
            ControlSize::Medium => (32.0, if icon_only { 7.0 } else { 12.0 }, 15.0, 13.0, 6.0),
        };

        let effective_fg = if self.disabled { t.disabled } else { fg };
        let mut el = div()
            .id(self.id)
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(5.0))
            .h(px(height))
            .min_w(if icon_only { px(height) } else { px(0.0) })
            .px(px(pad_x))
            .rounded(px(radius))
            .bg(if self.disabled { bg.opacity(0.45) } else { bg })
            .text_size(px(font_px))
            .font_weight(FontWeight::MEDIUM)
            .text_color(effective_fg)
            .whitespace_nowrap()
            .flex_shrink_0();

        if let Some(bc) = border_color {
            el = el.border_1().border_color(bc);
        }

        if let Some(icon_name) = self.icon {
            el = el.child(
                Icon::new(icon_name)
                    .size(px(icon_px))
                    .text_color(effective_fg)
                    .flex_shrink_0(),
            );
        }

        if let Some(label) = self.label {
            el = el.child(label);
        }

        if !self.disabled {
            el = el
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .active(move |s| s.bg(active_bg).text_color(hover_fg));
            if let Some(cb) = self.on_click {
                el = el.on_click(move |ev, window, cx| cb(ev, window, cx));
            }
        } else {
            el = el.cursor_default();
        }

        if let Some(tip) = self.tooltip {
            el = el.tooltip(move |_, cx| {
                let text = tip.clone();
                cx.new(move |_| SimpleTooltip { text }).into()
            });
        }

        el
    }
}
