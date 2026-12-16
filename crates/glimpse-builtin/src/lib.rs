//! Zero-IPC in-process built-in preview engine for Glimpse's everyday file formats.
//!
//! Handles ~90% of daily file previews directly inside the viewer's background pool with zero
//! worker spawn, zero DLL load, and zero JSON serialization overhead:
//! - Folders (filterable sortable `DataGrid` + `Split` `EmbeddedPreview` + Git branch badge)
//! - Text, Source Code, Diff, JSON/TOML/YAML/XML/INI & CSV/TSV (`chardetng` + `encoding_rs`)
//! - Lightweight pure-Rust syntax highlighter (~30 mainstream languages, ~150 KB; overridden
//!   automatically when external `dev.glimpse.highlight` is installed)
//! - Images & SVG (zero-dep header sniffer, EXIF orientation, animated GIF/WebP/APNG, native D4)
//! - Markdown (`pulldown-cmark` -> GPUI `RichText` / `RichTable` + clickable TOC sidebar)
//! - Common Archives (`zip`, `tar`, `tar.gz`/`tgz`, `gz` with Zip-Bomb-safe entry preview)
//! - HTML & Internet Shortcuts (`.html`, `.htm`, `.url`, `.webloc`)
//! - Fonts (`.ttf`, `.otf`, `.ttc` via `ttf-parser`)
//! - OS-Native PDF (`Windows.Data.Pdf` on Windows, `CoreGraphics CGPDFDocument` on macOS)
//!
//! External plugins installed in the user's plugins directory ALWAYS take priority over built-in
//! handlers when matching a file or capability.

pub mod archive;
pub mod folder;
pub mod font;
pub mod highlight;
pub mod html;
pub mod image;
pub mod markdown;
pub mod pdf;
pub mod text;

use std::path::Path;

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, FileProbe, HighlightRequest, HighlightResponse, HostEffect, PluginView,
    RenderContext, build_hex_fallback_view,
};

pub const BUILTIN_PREFIX: &str = "builtin.";

/// Result of dispatching an interactive UI event to a built-in handler.
pub enum BuiltinDispatchOutcome {
    View(Box<PluginView>),
    Effects {
        effects: Vec<HostEffect>,
        session_state: Option<String>,
    },
}

/// Optional callback allowing built-in text/markdown/html views to delegate syntax highlighting
/// to an installed external `dev.glimpse.highlight` plugin when present, falling back cleanly
/// to the built-in 30-language pure-Rust lexer otherwise.
pub type ExternalHighlightFn<'a> = &'a dyn Fn(&HighlightRequest) -> Option<HighlightResponse>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinKind {
    Folder,
    Image,
    Markdown,
    Html,
    Font,
    Pdf,
    Archive,
    Text,
}

fn classify(probe: &FileProbe) -> Option<BuiltinKind> {
    if probe.is_dir {
        return Some(BuiltinKind::Folder);
    }
    let ext = probe.extension.as_deref().unwrap_or("");
    if image::supports_ext(ext, probe.mime.as_deref()) {
        return Some(BuiltinKind::Image);
    }
    if markdown::supports_ext(ext) {
        return Some(BuiltinKind::Markdown);
    }
    if html::supports_ext(ext) {
        return Some(BuiltinKind::Html);
    }
    if font::supports_ext(ext) {
        return Some(BuiltinKind::Font);
    }
    if pdf::supports_ext(ext, probe.mime.as_deref()) {
        return Some(BuiltinKind::Pdf);
    }
    if archive::supports_ext(ext, &probe.file_name) {
        return Some(BuiltinKind::Archive);
    }
    if text::supports_probe(probe) {
        return Some(BuiltinKind::Text);
    }
    None
}

/// Returns `true` if `glimpse-builtin` provides a native in-process preview for `probe`.
pub fn can_handle(probe: &FileProbe) -> bool {
    classify(probe).is_some()
}

/// Returns `true` if `plugin_id` belongs to an in-process built-in handler.
pub fn is_builtin_plugin_id(plugin_id: &str) -> bool {
    plugin_id.starts_with(BUILTIN_PREFIX)
}

/// Opens `path` in-process using the built-in handler, falling back to the built-in Hex view
/// when no built-in format matches (never spawns a worker subprocess).
pub fn open(
    path: &Path,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let probe = FileProbe::from_path(path)?;
    match classify(&probe) {
        Some(BuiltinKind::Folder) => folder::open(&probe, ctx, cancel),
        Some(BuiltinKind::Image) => image::open(&probe, ctx, cancel, external_hl),
        Some(BuiltinKind::Markdown) => markdown::open(&probe, ctx, cancel, external_hl),
        Some(BuiltinKind::Html) => html::open(&probe, ctx, cancel, external_hl),
        Some(BuiltinKind::Font) => font::open(&probe, ctx),
        Some(BuiltinKind::Pdf) => pdf::open(&probe, ctx, cancel),
        Some(BuiltinKind::Archive) => archive::open(&probe, ctx, cancel),
        Some(BuiltinKind::Text) => text::open(&probe, ctx, cancel, external_hl),
        None => build_hex_fallback_view(&probe, cancel),
    }
}

/// Dispatches an interactive UI event for a `builtin.*` view directly in-process.
#[allow(clippy::too_many_arguments)]
pub fn dispatch(
    plugin_id: &str,
    path: &Path,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<BuiltinDispatchOutcome> {
    let probe = FileProbe::from_path(path)?;
    match plugin_id {
        folder::PLUGIN_ID => {
            folder::dispatch(&probe, session_state, event_id, payload, ctx, cancel)
        }
        image::PLUGIN_ID => image::dispatch(
            &probe,
            session_state,
            event_id,
            payload,
            ctx,
            cancel,
            external_hl,
        ),
        markdown::PLUGIN_ID => markdown::dispatch(
            &probe,
            session_state,
            event_id,
            payload,
            ctx,
            cancel,
            external_hl,
        ),
        html::PLUGIN_ID => html::dispatch(
            &probe,
            session_state,
            event_id,
            payload,
            ctx,
            cancel,
            external_hl,
        ),
        font::PLUGIN_ID => font::dispatch(&probe, session_state, event_id, payload, ctx),
        archive::PLUGIN_ID => {
            archive::dispatch(&probe, session_state, event_id, payload, ctx, cancel)
        }
        text::PLUGIN_ID => text::dispatch(
            &probe,
            session_state,
            event_id,
            payload,
            ctx,
            cancel,
            external_hl,
        ),
        pdf::PLUGIN_ID => pdf::dispatch(&probe, session_state, event_id, payload, ctx, cancel),
        _ => bail!("unknown built-in handler: {plugin_id}"),
    }
}

/// Resolves the active host [`glimpse_core::Locale`] from a [`RenderContext`].
#[inline]
pub(crate) fn locale_of(ctx: &RenderContext) -> glimpse_core::Locale {
    glimpse_core::Locale::from_tag(&ctx.locale).unwrap_or(glimpse_core::Locale::En)
}

/// Highlights a [`HighlightRequest`] in-process using the built-in 30-language pure-Rust lexer.
pub fn highlight_request(req: &HighlightRequest) -> HighlightResponse {
    highlight::highlight_request(req)
}

/// Helper invoking optional external highlighter first, then falling back to built-in lexer.
pub(crate) fn highlight_with_fallback(
    req: &HighlightRequest,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> HighlightResponse {
    if let Some(ext) = external_hl
        && let Some(resp) = ext(req)
    {
        return resp;
    }
    highlight::highlight_request(req)
}

/// Bounded read of up to `limit` bytes from `path` (never loads unbounded multi-GB files).
pub(crate) fn read_bounded(path: &Path, limit: usize) -> Result<(Vec<u8>, bool)> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(limit.min(64 * 1024));
    let mut take = file.take((limit + 1) as u64);
    take.read_to_end(&mut buf)?;
    let truncated = buf.len() > limit;
    if truncated {
        buf.truncate(limit);
    }
    Ok((buf, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn opens_and_dispatches_all_core_builtin_formats_in_process() {
        let dir = std::env::temp_dir().join(format!("glimpse-builtin-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ctx = RenderContext::new("en", true);
        let cancel = CancelToken::new();

        // 1. JSON + compact/pretty toggle
        let json_path = dir.join("config.json");
        std::fs::write(&json_path, r#"{"a":1,"b":[true,"ok"]}"#).unwrap();
        let view = open(&json_path, &ctx, &cancel, None).unwrap();
        assert_eq!(view.plugin_id, text::PLUGIN_ID);
        let out = dispatch(
            text::PLUGIN_ID,
            &json_path,
            view.session_state.as_deref(),
            "set_mode",
            Some("raw"),
            &ctx,
            &cancel,
            None,
        )
        .unwrap();
        assert!(matches!(out, BuiltinDispatchOutcome::View(_)));

        // 2. CSV + table/source toggle
        let csv_path = dir.join("data.csv");
        std::fs::write(&csv_path, "name,score\nAlice,95\nBob,88\n").unwrap();
        let csv_view = open(&csv_path, &ctx, &cancel, None).unwrap();
        assert!(matches!(
            csv_view.body,
            glimpse_core::UiNode::DataGrid { .. }
        ));

        // 3. Markdown + TOC sidebar
        let md_path = dir.join("README.md");
        std::fs::write(
            &md_path,
            "# Title\n\nParagraph with **bold** and `code`.\n\n## Section\n\n```rust\nfn main() {}\n```\n",
        )
        .unwrap();
        let md_view = open(&md_path, &ctx, &cancel, None).unwrap();
        assert_eq!(md_view.plugin_id, markdown::PLUGIN_ID);
        assert!(md_view.left_sidebar.is_some());

        // 4. SVG (native GPUI MediaStage, 0 WebView)
        let svg_path = dir.join("icon.svg");
        std::fs::write(
            &svg_path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle cx="32" cy="32" r="24"/></svg>"#,
        )
        .unwrap();
        let svg_view = open(&svg_path, &ctx, &cancel, None).unwrap();
        assert_eq!(svg_view.plugin_id, image::PLUGIN_ID);
        assert!(matches!(
            svg_view.body,
            glimpse_core::UiNode::MediaStage { .. }
        ));

        // 5. HTML (0 WebView by default, opt-in WebView toggle)
        let html_path = dir.join("index.html");
        std::fs::write(
            &html_path,
            "<html><head><title>Demo</title></head><body>Hi</body></html>",
        )
        .unwrap();
        let html_view = open(&html_path, &ctx, &cancel, None).unwrap();
        assert_eq!(html_view.plugin_id, html::PLUGIN_ID);
        assert!(matches!(
            html_view.body,
            glimpse_core::UiNode::VirtualText { .. }
        ));
        let web_out = dispatch(
            html::PLUGIN_ID,
            &html_path,
            html_view.session_state.as_deref(),
            "mode",
            Some("webview"),
            &ctx,
            &cancel,
            None,
        )
        .unwrap();
        match web_out {
            BuiltinDispatchOutcome::View(v) => {
                assert!(matches!(v.body, glimpse_core::UiNode::WebFrame { .. }))
            }
            _ => panic!("expected View"),
        }

        // 6. Folder + select -> Split EmbeddedPreview
        let folder_view = open(&dir, &ctx, &cancel, None).unwrap();
        assert_eq!(folder_view.plugin_id, folder::PLUGIN_ID);
        let sel_out = dispatch(
            folder::PLUGIN_ID,
            &dir,
            folder_view.session_state.as_deref(),
            "select",
            Some(md_path.to_str().unwrap()),
            &ctx,
            &cancel,
            None,
        )
        .unwrap();
        match sel_out {
            BuiltinDispatchOutcome::View(v) => {
                assert!(matches!(v.body, glimpse_core::UiNode::Split { .. }))
            }
            _ => panic!("expected Split view"),
        }

        // 7. ZIP archive + entry listing
        let zip_path = dir.join("sample.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("hello.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"hello archive").unwrap();
            zw.finish().unwrap();
        }
        let zip_view = open(&zip_path, &ctx, &cancel, None).unwrap();
        assert_eq!(zip_view.plugin_id, archive::PLUGIN_ID);

        // 8. PDF metadata overview
        let pdf_path = dir.join("doc.pdf");
        std::fs::write(
            &pdf_path,
            b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 3 >> endobj\n2 0 obj << /Title (Spec) >> endobj\n%%EOF",
        )
        .unwrap();
        let pdf_view = open(&pdf_path, &ctx, &cancel, None).unwrap();
        assert_eq!(pdf_view.plugin_id, pdf::PLUGIN_ID);

        // 9. Verify zh-CN i18n + SVG Preview/Source toggle & WebFrame zoom stepper
        let zh_ctx = RenderContext::new("zh-CN", true);
        let svg_zh = open(&svg_path, &zh_ctx, &cancel, None).unwrap();
        assert!(svg_zh.header_items.iter().any(|it| matches!(
            it,
            glimpse_core::HeaderItem::Stepper { label, .. } if label == "适应"
        )));
        let svg_src = dispatch(
            image::PLUGIN_ID,
            &svg_path,
            svg_zh.session_state.as_deref(),
            "svg_mode",
            Some("source"),
            &zh_ctx,
            &cancel,
            None,
        )
        .unwrap();
        match svg_src {
            BuiltinDispatchOutcome::View(v) => {
                assert!(matches!(v.body, glimpse_core::UiNode::VirtualText { .. }))
            }
            _ => panic!("expected SVG source VirtualText view"),
        }

        let anim_svg_path = dir.join("animated.svg");
        std::fs::write(
            &anim_svg_path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48"><circle cx="24" cy="24" r="10"><animate attributeName="r" from="10" to="20" dur="1s"/></circle></svg>"#,
        )
        .unwrap();
        let anim_view = open(&anim_svg_path, &zh_ctx, &cancel, None).unwrap();
        assert!(matches!(
            anim_view.body,
            glimpse_core::UiNode::WebFrame { .. }
        ));
        assert!(anim_view.header_items.iter().any(|it| matches!(
            it,
            glimpse_core::HeaderItem::Stepper { label, .. } if label == "适应"
        )));

        let folder_zh = open(&dir, &zh_ctx, &cancel, None).unwrap();
        assert_eq!(
            folder_zh
                .inspector_sections
                .first()
                .map(|s| s.title.as_str()),
            Some("文件夹")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
