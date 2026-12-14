//! Minimal bundled Lucide icon set (exactly 78 icons, ~27 KB uncompressed) + `Icon` element.

use std::borrow::Cow;

use gpui::*;

macro_rules! define_icons {
    ($( $variant:ident => $file:literal ),+ $(,)?) => {
        /// Unified icon catalog covering all `IconToken` values, host chrome, Settings, and Plugin Manager.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum IconName {
            $( $variant, )+
            /// Semantic alias for `IconName::X`.
            Close,
        }

        impl IconName {
            pub fn path(self) -> &'static str {
                match self {
                    $( Self::$variant => concat!("icons/", $file, ".svg"), )+
                    Self::Close => "icons/x.svg",
                }
            }
        }

        /// Zero-dependency GPUI `AssetSource` serving Glimpse's 78 compiled-in Lucide SVGs.
        pub struct GlimpseIconAssets;

        impl AssetSource for GlimpseIconAssets {
            fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
                let bytes: Option<&'static [u8]> = match path {
                    $( concat!("icons/", $file, ".svg") => Some(include_bytes!(concat!("../assets/icons/", $file, ".svg"))), )+
                    _ => None,
                };
                Ok(bytes.map(Cow::Borrowed))
            }

            fn list(&self, path: &str) -> Result<Vec<SharedString>> {
                if path.is_empty() || path == "icons" || path == "icons/" {
                    Ok(vec![
                        $( SharedString::from(concat!("icons/", $file, ".svg")), )+
                    ])
                } else {
                    Ok(Vec::new())
                }
            }
        }
    };
}

define_icons! {
    Archive => "archive",
    ArrowLeftRight => "arrow-left-right",
    ArrowUpDown => "arrow-up-down",
    ArrowUpToLine => "arrow-up-to-line",
    Binary => "binary",
    BookOpen => "book-open",
    Camera => "camera",
    Captions => "captions",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    ChevronsDownUp => "chevrons-down-up",
    Clock => "clock",
    Code => "code",
    Columns2 => "columns-2",
    Copy => "copy",
    Download => "download",
    Ellipsis => "ellipsis",
    ExternalLink => "external-link",
    Eye => "eye",
    File => "file",
    FileText => "file-text",
    Film => "film",
    FlipHorizontal2 => "flip-horizontal-2",
    FlipVertical2 => "flip-vertical-2",
    Folder => "folder",
    FolderOpen => "folder-open",
    Funnel => "funnel",
    Globe => "globe",
    Grid2x2 => "grid-2x2",
    Image => "image",
    Info => "info",
    Keyboard => "keyboard",
    Languages => "languages",
    LayoutGrid => "layout-grid",
    Link => "link",
    Lock => "lock",
    LockOpen => "lock-open",
    Map => "map",
    Maximize => "maximize",
    Maximize2 => "maximize-2",
    Minimize => "minimize",
    Minimize2 => "minimize-2",
    Minus => "minus",
    Monitor => "monitor",
    Moon => "moon",
    Music => "music",
    Package => "package",
    PanelLeft => "panel-left",
    Pause => "pause",
    Pin => "pin",
    PinOff => "pin-off",
    Play => "play",
    RefreshCw => "refresh-cw",
    Repeat => "repeat",
    RotateCcw => "rotate-ccw",
    RotateCw => "rotate-cw",
    Save => "save",
    Search => "search",
    Settings => "settings",
    SkipBack => "skip-back",
    SkipForward => "skip-forward",
    SlidersHorizontal => "sliders-horizontal",
    Sparkles => "sparkles",
    Sun => "sun",
    Table => "table",
    TableOfContents => "table-of-contents",
    TextWrap => "text-wrap",
    Trash => "trash",
    TriangleAlert => "triangle-alert",
    Type => "type",
    Volume2 => "volume-2",
    VolumeX => "volume-x",
    X => "x",
    ZoomIn => "zoom-in",
    ZoomOut => "zoom-out",
}

/// Lightweight SVG icon element styled via current text color.
#[derive(IntoElement)]
pub struct Icon {
    name: IconName,
    size: Pixels,
    color: Option<Hsla>,
    shrink_zero: bool,
}

impl Icon {
    pub fn new(name: IconName) -> Self {
        Self {
            name,
            size: px(16.0),
            color: None,
            shrink_zero: false,
        }
    }

    pub fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = size.into();
        self
    }

    pub fn text_color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }

    pub fn flex_shrink_0(mut self) -> Self {
        self.shrink_zero = true;
        self
    }

    pub fn small(mut self) -> Self {
        self.size = px(14.0);
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.size = px(12.0);
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = self.color.unwrap_or_else(|| window.text_style().color);
        let mut el = svg()
            .path(self.name.path())
            .size(self.size)
            .text_color(color);
        if self.shrink_zero {
            el = el.flex_shrink_0();
        }
        el
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn icon_assets_load_all_listed_svgs() {
        let list = GlimpseIconAssets.list("icons").unwrap();
        assert_eq!(list.len(), 78);
        for path in &list {
            let bytes = GlimpseIconAssets
                .load(path.as_ref())
                .unwrap()
                .expect("bundled svg must load");
            assert!(bytes.starts_with(b"<svg"), "invalid svg payload: {path}");
        }
        assert!(
            GlimpseIconAssets
                .load(IconName::Close.path())
                .unwrap()
                .is_some()
        );
    }
}
