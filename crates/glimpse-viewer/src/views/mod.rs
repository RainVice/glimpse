pub mod archive_view;
pub mod audio_view;
pub mod folder_view;
pub mod font_view;
pub mod image_view;
pub mod markdown_view;
pub mod pdf_view;
pub mod table_view;
pub mod text_view;

/// Case-insensitive substring matcher used across all views for `Ctrl+F` filtering.
pub fn contains_ci(haystack: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&query.to_ascii_lowercase())
}
