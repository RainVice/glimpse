#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::path::PathBuf;

use glimpse_core::{AppConfig, CancelToken, FileProbe, PreviewBody, PreviewDocument, format_bytes};
use glimpse_decoders::default_registry;
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    label::Label,
};
use gpui_kit::*;

actions!(glimpse, [Quit]);

struct GlimpseViewer {
    target_path: Option<PathBuf>,
    document: Option<PreviewDocument>,
    error_message: Option<String>,
    pinned: bool,
    show_spotter: bool,
}

impl GlimpseViewer {
    fn from_path(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return Self {
                target_path: None,
                document: None,
                error_message: None,
                pinned: false,
                show_spotter: false,
            };
        };

        let config = AppConfig::default();
        let registry = default_registry(&config);
        match FileProbe::from_path(&path)
            .map_err(anyhow::Error::from)
            .and_then(|probe| registry.decode(&probe, &CancelToken::new()))
        {
            Ok(document) => Self {
                target_path: Some(path),
                document: Some(document),
                error_message: None,
                pinned: false,
                show_spotter: false,
            },
            Err(err) => Self {
                target_path: Some(path),
                document: None,
                error_message: Some(err.to_string()),
                pinned: false,
                show_spotter: false,
            },
        }
    }

    fn render_body(&self, cx: &Context<Self>) -> Div {
        if let Some(err) = &self.error_message {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(Label::new("Failed to preview file"))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(err.clone()),
                );
        }

        let Some(doc) = &self.document else {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(Label::new("Glimpse"))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Pass a file or folder path: glimpse-viewer <path>"),
                );
        };

        let mut content = div().flex().flex_col().flex_1().p_4().gap_2();

        match &doc.body {
            PreviewBody::Text {
                content: text,
                encoding,
                truncated,
                total_bytes,
                ..
            } => {
                let preview_slice: String = text.lines().take(200).collect::<Vec<_>>().join("\n");
                content = content.child(
                    div()
                        .flex_1()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .child(preview_slice),
                );
                if *truncated {
                    content = content.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Truncated preview ({encoding}, total {})",
                                format_bytes(*total_bytes)
                            )),
                    );
                }
            }
            PreviewBody::Folder {
                entries, truncated, ..
            } => {
                let mut list = div().flex().flex_col().gap_1();
                for entry in entries.iter().take(60) {
                    let prefix = if entry.is_dir { "[DIR] " } else { "      " };
                    let size_str = if entry.is_dir {
                        String::new()
                    } else {
                        format_bytes(entry.size)
                    };
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .text_sm()
                            .child(format!("{prefix}{}", entry.name))
                            .child(
                                div()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(size_str),
                            ),
                    );
                }
                content = content.child(list);
                if *truncated {
                    content = content.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Additional items omitted in quick preview"),
                    );
                }
            }
            PreviewBody::Hex {
                lines,
                inspected_bytes,
                total_bytes,
            } => {
                let dump = lines
                    .iter()
                    .take(48)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                content = content
                    .child(
                        div()
                            .flex_1()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_xs()
                            .child(dump),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Hex inspection: {} of {}",
                                format_bytes(*inspected_bytes as u64),
                                format_bytes(*total_bytes)
                            )),
                    );
            }
            PreviewBody::PropertyCard { heading, summary } => {
                content = content.child(Label::new(heading.clone()));
                if let Some(s) = summary {
                    content = content.child(div().text_sm().child(s.clone()));
                }
            }
            PreviewBody::Image {
                width,
                height,
                format,
                ..
            } => {
                content = content.child(Label::new(format!("Image: {width}x{height} ({format})")));
            }
            PreviewBody::Unsupported { reason } => {
                content = content.child(Label::new(reason.clone()));
            }
        }

        if self.show_spotter && !doc.properties.is_empty() {
            let mut props_box = div()
                .flex()
                .flex_col()
                .p_3()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border);
            for item in &doc.properties {
                props_box = props_box.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(item.label.clone()),
                        )
                        .child(item.value.clone()),
                );
            }
            content = content.child(props_box);
        }

        content
    }
}

impl Render for GlimpseViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .document
            .as_ref()
            .map(|d| d.title.clone())
            .unwrap_or_else(|| "Glimpse".to_string());
        let subtitle = self
            .document
            .as_ref()
            .and_then(|d| d.subtitle.clone())
            .unwrap_or_default();
        let decoder_id = self
            .document
            .as_ref()
            .map(|d| d.decoder_id.clone())
            .unwrap_or_else(|| "idle".to_string());

        let open_path = self.target_path.clone();
        let pin_label = if self.pinned { "Pinned" } else { "Pin" };
        let info_label = if self.show_spotter {
            "Hide Info"
        } else {
            "Info"
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                // Top control bar
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div().flex().flex_col().child(Label::new(title)).child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(subtitle),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(Button::new("toggle-info").label(info_label).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.show_spotter = !this.show_spotter;
                                    cx.notify();
                                }),
                            ))
                            .child(Button::new("toggle-pin").label(pin_label).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.pinned = !this.pinned;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Button::new("open-default")
                                    .primary()
                                    .label("Open")
                                    .on_click(move |_, _, _| {
                                        if let Some(ref p) = open_path {
                                            let _ = native_platform().open_with_default(p);
                                        }
                                    }),
                            )
                            .child(
                                Button::new("close-window")
                                    .label("Close")
                                    .on_click(|_, _, cx| cx.quit()),
                            ),
                    ),
            )
            .child(self.render_body(cx))
            .child(
                // Footer status bar
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("Decoder: {decoder_id}"))
                    .child("Glimpse · Phase 0 Preview"),
            )
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_viewer=info".into()),
        )
        .init();

    let target_path = std::env::args_os().nth(1).map(PathBuf::from);

    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        cx.bind_keys([KeyBinding::new("escape", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        let initial_path = target_path.clone();
        open_window(WindowOptions::default(), cx, move |_, cx| {
            cx.new(|_| GlimpseViewer::from_path(initial_path))
        })
        .expect("failed to open Glimpse preview window");
        cx.activate(true);
    });
}
