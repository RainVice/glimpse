pub mod archive_view;
pub mod audio_view;
pub mod folder_view;
pub mod font_view;
pub mod html_view;
pub mod image_view;
pub mod markdown_view;
pub mod pdf_view;
pub mod table_view;
pub mod text_view;

use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon},
    *,
};

/// Case-insensitive substring matcher used across all views for `Ctrl+F` filtering.
pub fn contains_ci(haystack: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&query.to_ascii_lowercase())
}

/// Maps a file or directory name to a consistent Lucide SVG icon and semantic tint.
pub fn file_icon_spec(name: &str, is_dir: bool, is_expanded: bool, cx: &App) -> (IconName, Hsla) {
    if is_dir {
        let icon = if is_expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        return (icon, Hsla::from(rgb(0xD97706)));
    }

    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile" || lower.starts_with("dockerfile.") || lower == "makefile" {
        return (IconName::FileCode, Hsla::from(rgb(0x2563EB)));
    }

    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi"
        | "go" | "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "cs" | "java" | "kt"
        | "kts" | "gradle" | "swift" | "zig" | "lua" | "rb" | "php" | "sh" | "bash" | "zsh"
        | "ps1" | "bat" | "cmd" | "sql" | "html" | "htm" | "xhtml" | "mhtml" | "mht" | "css"
        | "scss" | "vue" | "svelte" | "xml" | "xaml" | "csproj" | "json" | "jsonc" | "jsonl"
        | "ndjson" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" | "iss" | "env"
        | "properties" | "editorconfig" | "reg" | "lock" | "cmake" | "proto" | "graphql" => {
            (IconName::FileCode, Hsla::from(rgb(0x2563EB)))
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst"
        | "tzst" | "zstd" | "glimpseplugin" | "qlplugin" => {
            (IconName::FileArchive, Hsla::from(rgb(0x7C3AED)))
        }
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico" | "tif" | "tiff"
        | "psd" | "ai" | "sketch" | "fig" | "qoi" | "tga" | "hdr" | "dds" => {
            (IconName::FileImage, Hsla::from(rgb(0x059669)))
        }
        "csv" | "tsv" | "xls" | "xlsx" | "xlsm" | "ods" => {
            (IconName::FileSpreadsheet, Hsla::from(rgb(0x0D9488)))
        }
        "wav" | "flac" | "mp3" | "m4a" | "ogg" | "aac" | "opus" => {
            (IconName::Music, Hsla::from(rgb(0xDB2777)))
        }
        "url" | "lnk" => (IconName::Link, Hsla::from(rgb(0x0284C7))),
        "md" | "markdown" | "mdx" | "txt" | "log" | "pdf" | "rtf" | "doc" | "docx" => {
            (IconName::FileText, Hsla::from(rgb(0x475569)))
        }
        _ => (IconName::File, cx.theme().muted_foreground),
    }
}

/// Renders a crisp 15x15 Lucide SVG icon for a file or folder entry.
pub fn render_file_icon(name: &str, is_dir: bool, is_expanded: bool, cx: &App) -> Icon {
    let (icon_name, color) = file_icon_spec(name, is_dir, is_expanded, cx);
    Icon::new(icon_name)
        .w(px(15.0))
        .h(px(15.0))
        .text_color(color)
        .flex_shrink_0()
}
