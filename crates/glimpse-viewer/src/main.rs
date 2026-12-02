#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod views;

use std::{path::PathBuf, sync::Arc};

use glimpse_core::{
    AppConfig, CacheKey, CancelToken, DecoderRegistry, FileProbe, PreviewBody, PreviewCache,
    PreviewDocument, format_bytes,
};
use glimpse_decoders::default_registry;
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    label::Label,
};
use gpui_kit::*;

use crate::views::{
    archive_view::render_archive_view,
    folder_view::render_folder_view,
    image_view::{render_image_view, to_gpui_image_format},
    markdown_view::render_markdown_view,
    table_view::render_table_view,
    text_view::render_text_view,
};

actions!(
    glimpse,
    [
        Dismiss,
        PrevFile,
        NextFile,
        ToggleSearch,
        CopyCurrent,
        ToggleSpotter,
        TogglePin,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

const ZOOM_STEPS: &[u32] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];

struct GlimpseViewer {
    focus_handle: FocusHandle,
    registry: Arc<DecoderRegistry>,
    cache: Arc<PreviewCache>,
    paths: Vec<PathBuf>,
    current_index: usize,
    document: Option<Arc<PreviewDocument>>,
    cached_gpui_image: Option<Arc<Image>>,
    error_message: Option<String>,
    pinned: bool,
    show_spotter: bool,
    show_search: bool,
    search_input: Entity<InputState>,
    search_query: String,
    active_sheet: usize,
    zoom_percent: Option<u32>,
    status_notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl GlimpseViewer {
    fn new(initial_paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = AppConfig::default();
        let registry = Arc::new(default_registry(&config));
        let cache = Arc::new(PreviewCache::new(config.preloader_capacity));
        let focus_handle = cx.focus_handle();

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find in preview... (Esc)"));
        let subscription = cx.subscribe_in(&search_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });

        let (paths, current_index) = resolve_navigation_list(initial_paths);

        let mut viewer = Self {
            focus_handle,
            registry,
            cache,
            paths,
            current_index,
            document: None,
            cached_gpui_image: None,
            error_message: None,
            pinned: false,
            show_spotter: false,
            show_search: false,
            search_input,
            search_query: String::new(),
            active_sheet: 0,
            zoom_percent: None,
            status_notice: None,
            _subscriptions: vec![subscription],
        };

        viewer.load_current();
        window.focus(&viewer.focus_handle, cx);
        viewer
    }

    fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    fn load_current(&mut self) {
        self.active_sheet = 0;
        self.zoom_percent = None;
        self.status_notice = None;
        self.cached_gpui_image = None;

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            self.error_message = None;
            return;
        };

        match decode_with_cache(&path, &self.registry, &self.cache) {
            Ok(doc) => {
                if let PreviewBody::Image {
                    format,
                    encoded_bytes,
                    ..
                } = &doc.body
                {
                    let img =
                        Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                    self.cached_gpui_image = Some(Arc::new(img));
                }
                self.document = Some(doc);
                self.error_message = None;
                self.spawn_preloader();
            }
            Err(err) => {
                self.document = None;
                self.error_message = Some(err.to_string());
            }
        }
    }

    /// Background Yazi-style preloader warming adjacent sibling files into the
    /// bounded LRU cache so `Left` / `Right` navigation feels instantaneous.
    fn spawn_preloader(&self) {
        if self.paths.len() <= 1 {
            return;
        }
        let mut neighbors = Vec::with_capacity(2);
        if self.current_index + 1 < self.paths.len() {
            neighbors.push(self.paths[self.current_index + 1].clone());
        }
        if self.current_index > 0 {
            neighbors.push(self.paths[self.current_index - 1].clone());
        }
        if neighbors.is_empty() {
            return;
        }

        let registry = self.registry.clone();
        let cache = self.cache.clone();
        std::thread::spawn(move || {
            for neighbor in neighbors {
                let _ = decode_with_cache(&neighbor, &registry, &cache);
            }
        });
    }

    fn navigate_delta(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.paths.len() <= 1 {
            return;
        }
        let len = self.paths.len() as isize;
        let next = (self.current_index as isize + delta).rem_euclid(len) as usize;
        if next != self.current_index {
            self.current_index = next;
            self.load_current();
            cx.notify();
        }
    }

    fn copy_current(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = &self.document else {
            return;
        };

        match &doc.body {
            PreviewBody::Image { .. } => {
                if let Some(img) = &self.cached_gpui_image {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some("Image copied to clipboard".into());
                    cx.notify();
                }
            }
            PreviewBody::Text { content, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                self.status_notice = Some("Text copied to clipboard".into());
                cx.notify();
            }
            PreviewBody::Markdown { raw_markdown, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(raw_markdown.clone()));
                self.status_notice = Some("Markdown copied to clipboard".into());
                cx.notify();
            }
            PreviewBody::Hex { lines, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                self.status_notice = Some("Hex dump copied to clipboard".into());
                cx.notify();
            }
            PreviewBody::Table { sheets, .. } => {
                if let Some(sheet) = sheets.get(self.active_sheet).or_else(|| sheets.first()) {
                    let mut out = String::new();
                    if !sheet.headers.is_empty() {
                        out.push_str(&sheet.headers.join("\t"));
                        out.push('\n');
                    }
                    for row in &sheet.rows {
                        out.push_str(&row.join("\t"));
                        out.push('\n');
                    }
                    cx.write_to_clipboard(ClipboardItem::new_string(out));
                    self.status_notice = Some("Table copied as TSV".into());
                    cx.notify();
                }
            }
            _ => {
                if let Some(path) = self.current_path() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        path.to_string_lossy().into_owned(),
                    ));
                    self.status_notice = Some("File path copied".into());
                    cx.notify();
                }
            }
        }
    }

    fn adjust_zoom(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. })
        ) {
            return;
        }
        let current = self.zoom_percent.unwrap_or(100);
        let next = if direction > 0 {
            ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > current)
                .unwrap_or(*ZOOM_STEPS.last().unwrap_or(&400))
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < current)
                .unwrap_or(*ZOOM_STEPS.first().unwrap_or(&25))
        };
        self.zoom_percent = Some(next);
        cx.notify();
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_search {
            self.show_search = false;
            self.search_query.clear();
            window.focus(&self.focus_handle, cx);
            cx.notify();
        } else {
            self.cache.clear();
            cx.quit();
        }
    }

    fn on_prev_file(&mut self, _: &PrevFile, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.navigate_delta(-1, cx);
        }
    }

    fn on_next_file(&mut self, _: &NextFile, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.navigate_delta(1, cx);
        }
    }

    fn on_toggle_search(&mut self, _: &ToggleSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search = !self.show_search;
        if self.show_search {
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.search_query.clear();
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn on_copy_current(&mut self, _: &CopyCurrent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.copy_current(cx);
        }
    }

    fn on_toggle_spotter(
        &mut self,
        _: &ToggleSpotter,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_spotter = !self.show_spotter;
        cx.notify();
    }

    fn on_toggle_pin(&mut self, _: &TogglePin, _window: &mut Window, cx: &mut Context<Self>) {
        self.pinned = !self.pinned;
        cx.notify();
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(1, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(-1, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_percent = None;
        cx.notify();
    }

    fn render_sheet_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.document.as_ref()?;
        let PreviewBody::Table { sheets, .. } = &doc.body else {
            return None;
        };
        if sheets.len() <= 1 {
            return None;
        }
        let mut bar = div().flex().flex_row().items_center().gap_1();
        for (idx, sheet) in sheets.iter().enumerate() {
            let mut btn = Button::new(("sheet-tab", idx)).label(sheet.name.clone());
            if idx == self.active_sheet {
                btn = btn.primary();
            }
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                this.active_sheet = idx;
                cx.notify();
            }));
            bar = bar.child(btn);
        }
        Some(bar.into_any_element())
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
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
                )
                .into_any_element();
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
                        .child("Pass one or more file paths: glimpse <path...>"),
                )
                .into_any_element();
        };

        let sheet_tabs = self.render_sheet_tabs(cx);

        match &doc.body {
            PreviewBody::Image {
                width,
                height,
                source_note,
                ..
            } => render_image_view(
                self.cached_gpui_image.as_ref(),
                *width,
                *height,
                self.zoom_percent,
                source_note.as_deref(),
                cx,
            ),
            PreviewBody::Text {
                content,
                encoding,
                highlighted_lines,
                truncated,
                total_bytes,
                ..
            } => render_text_view(
                content,
                encoding,
                highlighted_lines.as_deref(),
                *truncated,
                *total_bytes,
                &self.search_query,
                cx,
            ),
            PreviewBody::Markdown {
                blocks, truncated, ..
            } => render_markdown_view(blocks, *truncated, &self.search_query, cx),
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => render_archive_view(
                format,
                entries,
                *total_entries,
                *total_uncompressed,
                *truncated,
                &self.search_query,
                cx,
            ),
            PreviewBody::Table {
                format,
                sheets,
                truncated,
            } => render_table_view(
                format,
                sheets,
                self.active_sheet,
                *truncated,
                &self.search_query,
                sheet_tabs,
                cx,
            ),
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => render_folder_view(
                entries,
                *file_count,
                *dir_count,
                *total_bytes,
                *truncated,
                &self.search_query,
                cx,
            ),
            PreviewBody::Hex {
                lines,
                inspected_bytes,
                total_bytes,
            } => {
                let dump = lines[..lines.len().min(64)].join("\n");
                let mono = cx.theme().mono_font_family.clone();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .id("hex-scroll")
                            .flex_1()
                            .size_full()
                            .overflow_scroll()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .font_family(mono)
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
                    )
                    .into_any_element()
            }
            PreviewBody::PropertyCard { heading, summary } => {
                let mut el = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(Label::new(heading.clone()));
                if let Some(s) = summary {
                    el = el.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.clone()),
                    );
                }
                el.into_any_element()
            }
            PreviewBody::Unsupported { reason } => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(reason.clone()))
                .into_any_element(),
        }
    }

    fn render_spotter_sidebar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.show_spotter {
            return None;
        }
        let doc = self.document.as_ref()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;

        let mut panel = div()
            .flex()
            .flex_col()
            .w(px(260.0))
            .flex_shrink_0()
            .h_full()
            .p_3()
            .gap_2()
            .bg(cx.theme().secondary)
            .border_l_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child("INSPECTOR (SPOTTER)"),
            );

        for item in &doc.properties {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_xs().text_color(muted).child(item.label.clone()))
                    .child(div().text_xs().truncate().child(item.value.clone())),
            );
        }

        if let Some(path) = self.current_path() {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .py_1()
                    .child(div().text_xs().text_color(muted).child("Path"))
                    .child(div().text_xs().child(path.to_string_lossy().into_owned())),
            );
        }

        Some(panel.into_any_element())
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

        let is_image = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. })
        );
        let open_path = self.current_path().cloned();
        let pin_label = if self.pinned { "Pinned" } else { "Pin" };
        let info_label = if self.show_spotter {
            "Hide Info"
        } else {
            "Info"
        };
        let zoom_label = self
            .zoom_percent
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "Fit".to_string());

        let mut controls = div().flex().flex_row().items_center().gap_1();

        if self.paths.len() > 1 {
            controls = controls
                .child(Button::new("prev-file").label("<").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.navigate_delta(-1, cx);
                    },
                )))
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{}/{}", self.current_index + 1, self.paths.len())),
                )
                .child(Button::new("next-file").label(">").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.navigate_delta(1, cx);
                    },
                )));
        }

        if is_image {
            controls = controls
                .child(
                    Button::new("zoom-out")
                        .label("-")
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(-1, cx))),
                )
                .child(
                    Button::new("zoom-reset")
                        .label(zoom_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_percent = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("zoom-in")
                        .label("+")
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(1, cx))),
                );
        } else if self.document.is_some() {
            controls = controls.child(Button::new("toggle-search").label("Find").on_click(
                cx.listener(|this, _, window, cx| {
                    this.on_toggle_search(&ToggleSearch, window, cx);
                }),
            ));
        }

        controls = controls
            .child(
                Button::new("copy-current")
                    .label("Copy")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_current(cx))),
            )
            .child(
                Button::new("toggle-info")
                    .label(info_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_spotter = !this.show_spotter;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("toggle-pin")
                    .label(pin_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pinned = !this.pinned;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("open-default")
                    .primary()
                    .label("Open")
                    .on_click(move |_, _, _| {
                        if let Some(p) = &open_path {
                            let _ = native_platform().open_with_default(p);
                        }
                    }),
            )
            .child(
                Button::new("close-window")
                    .label("Close")
                    .on_click(|_, _, cx| cx.quit()),
            );

        let mut main_area = div()
            .flex()
            .flex_row()
            .flex_1()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(self.render_body(cx));

        if let Some(sidebar) = self.render_spotter_sidebar(cx) {
            main_area = main_area.child(sidebar);
        }

        let footer_right = self.status_notice.clone().unwrap_or_else(|| {
            "Esc: Close · ←/→: Switch · Ctrl/Cmd+F: Find · Ctrl/Cmd+C: Copy".into()
        });

        let mut root = div()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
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
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Label::new(title))
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(subtitle),
                            ),
                    )
                    .child(controls),
            );

        if self.show_search {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .bg(cx.theme().secondary)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().child(Input::new(&self.search_input)))
                    .child(
                        Button::new("close-search")
                            .label("Done")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_dismiss(&Dismiss, window, cx);
                            })),
                    ),
            );
        }

        root.child(main_area).child(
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
                .child(format!(
                    "Decoder: {decoder_id} · Preloader cache: {}",
                    self.cache.len()
                ))
                .child(footer_right),
        )
    }
}

fn resolve_navigation_list(initial_paths: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
    match initial_paths.len() {
        0 => (Vec::new(), 0),
        1 => {
            let target = &initial_paths[0];
            if let Ok(probe) = FileProbe::from_path(target) {
                probe.discover_siblings()
            } else {
                (initial_paths, 0)
            }
        }
        _ => (initial_paths, 0),
    }
}

fn decode_with_cache(
    path: &PathBuf,
    registry: &DecoderRegistry,
    cache: &PreviewCache,
) -> anyhow::Result<Arc<PreviewDocument>> {
    let probe = FileProbe::from_path(path)?;
    let key = CacheKey::from_probe(&probe);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }
    let doc = Arc::new(registry.decode(&probe, &CancelToken::new())?);
    cache.insert(key, doc.clone());
    Ok(doc)
}

fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("left", PrevFile, None),
        KeyBinding::new("right", NextFile, None),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-f", ToggleSearch, None),
        KeyBinding::new("cmd-c", CopyCurrent, None),
        KeyBinding::new("cmd-i", ToggleSpotter, None),
        KeyBinding::new("cmd-p", TogglePin, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ToggleSearch, None),
        KeyBinding::new("ctrl-c", CopyCurrent, None),
        KeyBinding::new("ctrl-i", ToggleSpotter, None),
        KeyBinding::new("ctrl-p", TogglePin, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
    ]);
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_viewer=info".into()),
        )
        .init();

    let initial_paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();

    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(960.0), px(680.0)), cx);
        let paths = initial_paths.clone();
        open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| GlimpseViewer::new(paths, window, cx)),
        )
        .expect("failed to open Glimpse preview window");
        cx.activate(true);
    });
}
