use std::sync::OnceLock;

/// Supported UI locales. Defaults to matching the host OS display language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    ZhCn,
    ZhTw,
    Ja,
    En,
}

impl Locale {
    /// Parses a BCP-47 / POSIX locale tag (e.g. `"zh-CN"`, `"zh_Hant_TW"`, `"ja_JP.UTF-8"`, `"en-US"`).
    pub fn from_tag(tag: &str) -> Option<Self> {
        let norm = tag.trim().to_ascii_lowercase().replace('_', "-");
        if norm.is_empty() || norm == "c" || norm == "posix" {
            return None;
        }
        if norm.starts_with("zh") {
            if norm.contains("hant")
                || norm.contains("-tw")
                || norm.contains("-hk")
                || norm.contains("-mo")
            {
                return Some(Self::ZhTw);
            }
            return Some(Self::ZhCn);
        }
        if norm.starts_with("ja") {
            return Some(Self::Ja);
        }
        if norm.starts_with("en") {
            return Some(Self::En);
        }
        None
    }

    /// Detects the active system UI locale (cached once per process).
    /// Respects `GLIMPSE_LANG` override when set.
    pub fn detect_system() -> Self {
        if let Ok(override_tag) = std::env::var("GLIMPSE_LANG")
            && let Some(locale) = Self::from_tag(&override_tag)
        {
            return locale;
        }

        static SYSTEM_LOCALE: OnceLock<Locale> = OnceLock::new();
        *SYSTEM_LOCALE.get_or_init(detect_os_locale)
    }

    /// Cycles through available locales for the in-app quick language switcher.
    pub const fn next(self) -> Self {
        match self {
            Self::ZhCn => Self::ZhTw,
            Self::ZhTw => Self::En,
            Self::En => Self::Ja,
            Self::Ja => Self::ZhCn,
        }
    }

    /// Resolves active locale from persisted config override (or OS display language when `None`).
    pub fn from_config_or_system(config: &crate::AppConfig) -> Self {
        if let Some(tag) = config.language.as_deref()
            && let Some(locale) = Self::from_tag(tag)
        {
            return locale;
        }
        Self::detect_system()
    }

    /// Canonical BCP-47 tag saved into `config.toml`.
    pub const fn to_config_tag(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::Ja => "ja",
            Self::En => "en",
        }
    }

    /// Short display code shown in tooltips/badges.
    pub const fn short_code(self) -> &'static str {
        match self {
            Self::ZhCn => "简中",
            Self::ZhTw => "繁中",
            Self::Ja => "日本語",
            Self::En => "EN",
        }
    }

    /// Native display name of this locale.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Ja => "日本語",
            Self::En => "English",
        }
    }

    /// Returns the static localized string table for this locale.
    pub const fn strings(self) -> &'static Strings {
        match self {
            Self::ZhCn => &ZH_CN,
            Self::ZhTw => &ZH_TW,
            Self::Ja => &JA,
            Self::En => &EN,
        }
    }
}

fn detect_os_locale() -> Locale {
    #[cfg(target_os = "windows")]
    {
        if let Some(locale) = detect_windows_ui_locale() {
            return locale;
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(locale) = detect_macos_ui_locale() {
            return locale;
        }
    }

    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var)
            && let Some(locale) = Locale::from_tag(&val)
        {
            return locale;
        }
    }

    Locale::En
}

#[cfg(target_os = "windows")]
fn detect_windows_ui_locale() -> Option<Locale> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }

    // SAFETY: Standard Win32 kernel32 query taking no arguments.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    let sublang = (lang_id >> 10) & 0x3F;

    match primary {
        // LANG_CHINESE
        0x04 => match sublang {
            // SUBLANG_CHINESE_SIMPLIFIED (0x02) or SUBLANG_CHINESE_SINGAPORE (0x04)
            0x02 | 0x04 => Some(Locale::ZhCn),
            // SUBLANG_CHINESE_TRADITIONAL (TW/HK/MO)
            _ => Some(Locale::ZhTw),
        },
        // LANG_JAPANESE
        0x11 => Some(Locale::Ja),
        // LANG_ENGLISH
        0x09 => Some(Locale::En),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_ui_locale() -> Option<Locale> {
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let trimmed = line.trim().trim_matches(|c| c == '"' || c == ',');
        if let Some(locale) = Locale::from_tag(trimmed) {
            return Some(locale);
        }
    }
    None
}

/// Complete localized UI string catalog for Glimpse (viewer + tray).
pub struct Strings {
    // Header button tooltips
    pub tip_topmost_on: &'static str,
    pub tip_topmost_off: &'static str,
    pub tip_pin_on: &'static str,
    pub tip_pin_off: &'static str,
    pub tip_back: &'static str,
    pub tip_prev_page: &'static str,
    pub tip_next_page: &'static str,
    pub tip_prev_file: &'static str,
    pub tip_next_file: &'static str,
    pub tip_zoom_out: &'static str,
    pub tip_zoom_in: &'static str,
    pub tip_zoom_reset: &'static str,
    pub tip_md_toc: &'static str,
    pub tip_md_rendered: &'static str,
    pub tip_md_source: &'static str,
    pub tip_search: &'static str,
    pub tip_copy: &'static str,
    pub tip_inspector: &'static str,
    pub tip_open_default: &'static str,
    pub tip_language: &'static str,
    pub tip_fullscreen: &'static str,
    pub tip_exit_fullscreen: &'static str,
    pub tip_close: &'static str,
    pub tip_close_search: &'static str,
    pub tip_expand_all: &'static str,
    pub tip_collapse_all: &'static str,
    pub tip_copy_path: &'static str,
    pub tip_rotate: &'static str,
    pub tip_checkerboard: &'static str,
    pub tip_toggle_tree_hide: &'static str,
    pub tip_toggle_tree_show: &'static str,
    pub tip_html_rendered: &'static str,
    pub tip_html_source: &'static str,
    pub tip_open_browser: &'static str,

    // General labels & placeholders
    pub search_placeholder: &'static str,
    pub zoom_fit: &'static str,
    pub install_plugin: &'static str,
    pub install_short: &'static str,
    pub empty_prompt: &'static str,
    pub unable_to_preview: &'static str,
    pub inspector_title: &'static str,
    pub toc_title: &'static str,
    pub toc_empty: &'static str,
    pub md_rendered: &'static str,
    pub md_source: &'static str,
    pub md_truncated: &'static str,
    pub html_rendered: &'static str,
    pub html_source: &'static str,
    pub open_in_browser: &'static str,
    pub expand_all: &'static str,
    pub collapse_all: &'static str,
    pub split_folder_hint: &'static str,

    // Column headers & view labels
    pub col_name: &'static str,
    pub col_archive_hint: &'static str,
    pub col_size: &'static str,
    pub col_packed: &'static str,
    pub unit_folders: &'static str,
    pub unit_files: &'static str,
    pub unit_items: &'static str,
    pub unit_uncompressed: &'static str,
    pub unit_matches: &'static str,
    pub unit_rows: &'static str,
    pub sheet_label: &'static str,
    pub empty_spreadsheet: &'static str,
    pub folder_truncated: &'static str,
    pub archive_truncated: &'static str,
    pub table_truncated: &'static str,
    pub text_excerpt: &'static str,
    pub text_total: &'static str,
    pub hex_inspection: &'static str,
    pub hex_of: &'static str,
    pub pdf_no_pages: &'static str,
    pub pdf_preparing: &'static str,
    pub pdf_page: &'static str,
    pub pdf_truncated_prefix: &'static str,
    pub pdf_truncated_suffix: &'static str,
    pub image_prepare_error: &'static str,
    pub audio_play_hint: &'static str,
    pub audio_mono: &'static str,
    pub audio_stereo: &'static str,
    pub audio_ch: &'static str,
    pub font_weight: &'static str,
    pub font_glyphs: &'static str,
    pub font_monospace: &'static str,
    pub font_proportional: &'static str,
    pub font_italic: &'static str,
    pub font_upright: &'static str,
    pub font_cjk: &'static str,
    pub font_latin: &'static str,

    // Toast notices
    pub toast_image_copied: &'static str,
    pub toast_pdf_copied: &'static str,
    pub toast_text_copied: &'static str,
    pub toast_md_copied: &'static str,
    pub toast_hex_copied: &'static str,
    pub toast_table_copied: &'static str,
    pub toast_path_copied: &'static str,
    pub toast_archive_error: &'static str,
    pub toast_plugin_installed: &'static str,
    pub toast_plugin_failed: &'static str,
    pub toast_language_switched: &'static str,

    // Inspector property labels
    pub prop_type: &'static str,
    pub prop_encoding: &'static str,
    pub prop_size: &'static str,
    pub prop_lines: &'static str,
    pub prop_headings: &'static str,
    pub prop_blocks: &'static str,
    pub prop_dimensions: &'static str,
    pub prop_format: &'static str,
    pub prop_entries: &'static str,
    pub prop_uncompressed: &'static str,
    pub prop_compressed: &'static str,
    pub prop_sheets: &'static str,
    pub prop_pages: &'static str,
    pub prop_family: &'static str,
    pub prop_style: &'static str,
    pub prop_glyphs: &'static str,
    pub prop_weight: &'static str,
    pub prop_title: &'static str,
    pub prop_artist: &'static str,
    pub prop_album: &'static str,
    pub prop_duration: &'static str,
    pub prop_sample_rate: &'static str,
    pub prop_channels: &'static str,
    pub prop_bitrate: &'static str,
    pub prop_folders: &'static str,
    pub prop_files: &'static str,
    pub prop_path: &'static str,

    // Windows system tray strings
    pub tray_header: &'static str,
    pub tray_tip: &'static str,
    pub tray_ready_title: &'static str,
    pub tray_ready_body: &'static str,
    pub tray_autostart: &'static str,
    pub tray_plugins: &'static str,
    pub tray_language: &'static str,
    pub tray_lang_system: &'static str,
    pub tray_quit: &'static str,
}

impl Strings {
    /// Translates known English property keys emitted by decoders into the active locale.
    pub fn translate_property_label<'a>(&self, key: &'a str) -> &'a str {
        match key {
            "Type" => self.prop_type,
            "Encoding" => self.prop_encoding,
            "Size" => self.prop_size,
            "Lines (loaded)" | "Lines" => self.prop_lines,
            "Headings" => self.prop_headings,
            "Blocks" => self.prop_blocks,
            "Dimensions" => self.prop_dimensions,
            "Format" => self.prop_format,
            "Entries" => self.prop_entries,
            "Uncompressed" => self.prop_uncompressed,
            "Compressed" => self.prop_compressed,
            "Sheets" => self.prop_sheets,
            "Pages" => self.prop_pages,
            "Family" => self.prop_family,
            "Style" | "Subfamily" => self.prop_style,
            "Glyphs" => self.prop_glyphs,
            "Weight" => self.prop_weight,
            "Title" => self.prop_title,
            "Artist" => self.prop_artist,
            "Album" => self.prop_album,
            "Duration" => self.prop_duration,
            "Sample Rate" => self.prop_sample_rate,
            "Channels" => self.prop_channels,
            "Bitrate" => self.prop_bitrate,
            "Folders" => self.prop_folders,
            "Files" => self.prop_files,
            "Path" => self.prop_path,
            other => other,
        }
    }
}

const ZH_CN: Strings = Strings {
    tip_topmost_on: "窗口置顶（已开启，点击取消）",
    tip_topmost_off: "窗口置顶（保持悬浮在最前）",
    tip_pin_on: "固定窗口（已固定，不会自动隐藏，Ctrl+P）",
    tip_pin_off: "固定窗口（防止切换文件时自动关闭，Ctrl+P）",
    tip_back: "返回上一级 (Esc)",
    tip_prev_page: "上一页 (←)",
    tip_next_page: "下一页 (→)",
    tip_prev_file: "上一个文件 (←)",
    tip_next_file: "下一个文件 (→)",
    tip_zoom_out: "缩小 (Ctrl+-)",
    tip_zoom_in: "放大 (Ctrl+=)",
    tip_zoom_reset: "恢复自适应大小 (Ctrl+0)",
    tip_md_toc: "显示 / 隐藏目录大纲",
    tip_md_rendered: "切换到渲染预览模式",
    tip_md_source: "切换到 Markdown 源码模式",
    tip_search: "在预览中查找 (Ctrl+F)",
    tip_copy: "复制当前内容 (Ctrl+C)",
    tip_inspector: "文件详情面板 (Ctrl+I)",
    tip_open_default: "用系统默认程序打开 (Enter)",
    tip_language: "切换界面语言（默认跟随系统）",
    tip_fullscreen: "全屏显示",
    tip_exit_fullscreen: "退出全屏",
    tip_close: "关闭预览 (Space / Esc)",
    tip_close_search: "关闭查找栏 (Esc)",
    tip_expand_all: "展开全部文件夹",
    tip_collapse_all: "折叠全部文件夹",
    tip_copy_path: "复制完整路径",
    tip_rotate: "顺时针旋转 90°",
    tip_checkerboard: "切换透明棋盘格背景",
    tip_toggle_tree_hide: "收起左侧文件树",
    tip_toggle_tree_show: "显示左侧文件树",
    tip_html_rendered: "切换到网页排版预览",
    tip_html_source: "切换到 HTML 源码视图",
    tip_open_browser: "在默认浏览器中打开",

    search_placeholder: "在预览中搜索... (按 Esc 退出)",
    zoom_fit: "适应",
    install_plugin: "安装插件",
    install_short: "安装",
    empty_prompt: "在资源管理器中选中任意文件，按空格键即可快速预览。",
    unable_to_preview: "无法预览此文件",
    inspector_title: "文件详情",
    toc_title: "目录大纲",
    toc_empty: "文档暂无标题",
    md_rendered: "渲染",
    md_source: "源码",
    md_truncated: "大文件 Markdown 预览已截断显示前部内容",
    html_rendered: "预览",
    html_source: "源码",
    open_in_browser: "浏览器打开",
    expand_all: "全部展开",
    collapse_all: "全部折叠",
    split_folder_hint: "文件夹目录树（点击文件夹展开，点击文件右侧预览）",

    col_name: "名称",
    col_archive_hint: "压缩包目录树（点击文件夹展开，点击文件右侧预览）",
    col_size: "大小",
    col_packed: "压缩后",
    unit_folders: "个文件夹",
    unit_files: "个文件",
    unit_items: "项",
    unit_uncompressed: "解压后",
    unit_matches: "项匹配",
    unit_rows: "行",
    sheet_label: "工作表",
    empty_spreadsheet: "空电子表格",
    folder_truncated: "仅显示前 200 项",
    archive_truncated: "仅显示前 500 项",
    table_truncated: "仅预览前 300 行",
    text_excerpt: "已截断显示",
    text_total: "总计",
    hex_inspection: "十六进制视图",
    hex_of: "/",
    pdf_no_pages: "PDF 不包含可渲染的页面",
    pdf_preparing: "正在渲染 PDF 页面...",
    pdf_page: "第",
    pdf_truncated_prefix: "（已预加载前",
    pdf_truncated_suffix: "页）",
    image_prepare_error: "无法加载图片表面",
    audio_play_hint: "按 Enter 或点击右上角「默认程序打开」按钮播放音频",
    audio_mono: "单声道",
    audio_stereo: "立体声",
    audio_ch: "声道",
    font_weight: "字重",
    font_glyphs: "个字形",
    font_monospace: "等宽字体",
    font_proportional: "比例字体",
    font_italic: "斜体",
    font_upright: "正体",
    font_cjk: "支持中文/CJK",
    font_latin: "拉丁字符集",

    toast_image_copied: "图片已复制到剪贴板",
    toast_pdf_copied: "当前 PDF 页已复制为图片",
    toast_text_copied: "文本内容已复制",
    toast_md_copied: "Markdown 源码已复制",
    toast_hex_copied: "十六进制内容已复制",
    toast_table_copied: "表格内容已复制 (TSV)",
    toast_path_copied: "文件路径已复制",
    toast_archive_error: "无法预览压缩包内文件",
    toast_plugin_installed: "插件已安装并立即可用",
    toast_plugin_failed: "插件安装失败",
    toast_language_switched: "界面语言已切换为",

    prop_type: "类型",
    prop_encoding: "编码",
    prop_size: "大小",
    prop_lines: "已加载行数",
    prop_headings: "标题数",
    prop_blocks: "区块数",
    prop_dimensions: "分辨率",
    prop_format: "格式",
    prop_entries: "条目数",
    prop_uncompressed: "解压后大小",
    prop_compressed: "压缩后大小",
    prop_sheets: "工作表数",
    prop_pages: "总页数",
    prop_family: "字体家族",
    prop_style: "样式",
    prop_glyphs: "字形数",
    prop_weight: "字重",
    prop_title: "标题",
    prop_artist: "艺术家",
    prop_album: "专辑",
    prop_duration: "时长",
    prop_sample_rate: "采样率",
    prop_channels: "声道",
    prop_bitrate: "码率",
    prop_folders: "文件夹数",
    prop_files: "文件数",
    prop_path: "路径",

    tray_header: "Glimpse（按空格键快速预览）",
    tray_tip: "Glimpse — 按空格键快速预览文件",
    tray_ready_title: "Glimpse 已在后台就绪",
    tray_ready_body: "在文件资源管理器或桌面选中任意文件，按空格键即可瞬间预览。",
    tray_autostart: "开机自动启动",
    tray_plugins: "打开插件目录",
    tray_language: "界面语言 (Language)",
    tray_lang_system: "跟随系统",
    tray_quit: "退出 Glimpse",
};

const ZH_TW: Strings = Strings {
    tip_topmost_on: "視窗置頂（已開啟，點擊取消）",
    tip_topmost_off: "視窗置頂（保持懸浮在最上層）",
    tip_pin_on: "釘選視窗（已釘選，不會自動隱藏，Ctrl+P）",
    tip_pin_off: "釘選視窗（防止切換檔案時自動關閉，Ctrl+P）",
    tip_back: "返回上一層 (Esc)",
    tip_prev_page: "上一頁 (←)",
    tip_next_page: "下一頁 (→)",
    tip_prev_file: "上一個檔案 (←)",
    tip_next_file: "下一個檔案 (→)",
    tip_zoom_out: "縮小 (Ctrl+-)",
    tip_zoom_in: "放大 (Ctrl+=)",
    tip_zoom_reset: "恢復自適應大小 (Ctrl+0)",
    tip_md_toc: "顯示 / 隱藏目錄大綱",
    tip_md_rendered: "切換至渲染預覽模式",
    tip_md_source: "切換至 Markdown 原始碼模式",
    tip_search: "在預覽中搜尋 (Ctrl+F)",
    tip_copy: "複製目前內容 (Ctrl+C)",
    tip_inspector: "檔案詳情面板 (Ctrl+I)",
    tip_open_default: "以預設程式開啟 (Enter)",
    tip_language: "切換介面語言（預設跟隨系統）",
    tip_fullscreen: "全螢幕顯示",
    tip_exit_fullscreen: "退出全螢幕",
    tip_close: "關閉預覽 (Space / Esc)",
    tip_close_search: "關閉搜尋列 (Esc)",
    tip_expand_all: "展開全部資料夾",
    tip_collapse_all: "摺疊全部資料夾",
    tip_copy_path: "複製完整路徑",
    tip_rotate: "順時針旋轉 90°",
    tip_checkerboard: "切換透明棋盤格背景",
    tip_toggle_tree_hide: "收起左側檔案樹",
    tip_toggle_tree_show: "顯示左側檔案樹",
    tip_html_rendered: "切換至網頁排版預覽",
    tip_html_source: "切換至 HTML 原始碼檢視",
    tip_open_browser: "於預設瀏覽器開啟",

    search_placeholder: "在預覽中搜尋... (按 Esc 離開)",
    zoom_fit: "適應",
    install_plugin: "安裝外掛",
    install_short: "安裝",
    empty_prompt: "在檔案總管中選取任意檔案，按空白鍵即可快速預覽。",
    unable_to_preview: "無法預覽此檔案",
    inspector_title: "檔案詳情",
    toc_title: "目錄大綱",
    toc_empty: "文件尚無標題",
    md_rendered: "渲染",
    md_source: "原始碼",
    md_truncated: "大型 Markdown 檔案已截斷顯示前段內容",
    html_rendered: "預覽",
    html_source: "原始碼",
    open_in_browser: "瀏覽器開啟",
    expand_all: "全部展開",
    collapse_all: "全部摺疊",
    split_folder_hint: "資料夾目錄樹（點擊資料夾展開，點擊檔案右側預覽）",

    col_name: "名稱",
    col_archive_hint: "壓縮檔目錄樹（點擊資料夾展開，點擊檔案右側預覽）",
    col_size: "大小",
    col_packed: "壓縮後",
    unit_folders: "個資料夾",
    unit_files: "個檔案",
    unit_items: "項",
    unit_uncompressed: "解壓後",
    unit_matches: "項符合",
    unit_rows: "列",
    sheet_label: "工作表",
    empty_spreadsheet: "空白試算表",
    folder_truncated: "僅顯示前 200 項",
    archive_truncated: "僅顯示前 500 項",
    table_truncated: "僅預覽前 300 列",
    text_excerpt: "已截斷顯示",
    text_total: "總計",
    hex_inspection: "十六進位檢視",
    hex_of: "/",
    pdf_no_pages: "PDF 不包含可渲染的頁面",
    pdf_preparing: "正在渲染 PDF 頁面...",
    pdf_page: "第",
    pdf_truncated_prefix: "（已預載前",
    pdf_truncated_suffix: "頁）",
    image_prepare_error: "無法載入圖片表面",
    audio_play_hint: "按 Enter 或點擊右上角「以預設程式開啟」按鈕播放音訊",
    audio_mono: "單聲道",
    audio_stereo: "立體聲",
    audio_ch: "聲道",
    font_weight: "字重",
    font_glyphs: "個字形",
    font_monospace: "等寬字體",
    font_proportional: "比例字體",
    font_italic: "斜體",
    font_upright: "正體",
    font_cjk: "支援中文/CJK",
    font_latin: "拉丁字元集",

    toast_image_copied: "圖片已複製至剪貼簿",
    toast_pdf_copied: "目前 PDF 頁已複製為圖片",
    toast_text_copied: "文字內容已複製",
    toast_md_copied: "Markdown 原始碼已複製",
    toast_hex_copied: "十六進位內容已複製",
    toast_table_copied: "表格內容已複製 (TSV)",
    toast_path_copied: "檔案路徑已複製",
    toast_archive_error: "無法預覽壓縮檔內檔案",
    toast_plugin_installed: "外掛已安裝並立即可用",
    toast_plugin_failed: "外掛安裝失敗",
    toast_language_switched: "介面語言已切換為",

    prop_type: "類型",
    prop_encoding: "編碼",
    prop_size: "大小",
    prop_lines: "已載入行數",
    prop_headings: "標題數",
    prop_blocks: "區塊數",
    prop_dimensions: "解析度",
    prop_format: "格式",
    prop_entries: "項目數",
    prop_uncompressed: "解壓後大小",
    prop_compressed: "壓縮後大小",
    prop_sheets: "工作表數",
    prop_pages: "總頁數",
    prop_family: "字體家族",
    prop_style: "樣式",
    prop_glyphs: "字形數",
    prop_weight: "字重",
    prop_title: "標題",
    prop_artist: "演出者",
    prop_album: "專輯",
    prop_duration: "長度",
    prop_sample_rate: "取樣率",
    prop_channels: "聲道",
    prop_bitrate: "位元率",
    prop_folders: "資料夾數",
    prop_files: "檔案數",
    prop_path: "路徑",

    tray_header: "Glimpse（按空白鍵快速預覽）",
    tray_tip: "Glimpse — 按空白鍵快速預覽檔案",
    tray_ready_title: "Glimpse 已在背景就緒",
    tray_ready_body: "在檔案總管或桌面選取任意檔案，按空白鍵即可瞬間預覽。",
    tray_autostart: "開機自動啟動",
    tray_plugins: "開啟外掛資料夾",
    tray_language: "介面語言 (Language)",
    tray_lang_system: "跟隨系統",
    tray_quit: "結束 Glimpse",
};

const JA: Strings = Strings {
    tip_topmost_on: "最前面に表示（オン、クリックで解除）",
    tip_topmost_off: "最前面に表示",
    tip_pin_on: "ウィンドウを固定中 (Ctrl+P)",
    tip_pin_off: "ウィンドウを固定 (Ctrl+P)",
    tip_back: "前の階層に戻る (Esc)",
    tip_prev_page: "前のページ (←)",
    tip_next_page: "次のページ (→)",
    tip_prev_file: "前のファイル (←)",
    tip_next_file: "次のファイル (→)",
    tip_zoom_out: "縮小 (Ctrl+-)",
    tip_zoom_in: "拡大 (Ctrl+=)",
    tip_zoom_reset: "画面に合わせる (Ctrl+0)",
    tip_md_toc: "目次の表示 / 非表示",
    tip_md_rendered: "レンダリング表示に切り替え",
    tip_md_source: "Markdown ソース表示に切り替え",
    tip_search: "プレビュー内を検索 (Ctrl+F)",
    tip_copy: "内容をコピー (Ctrl+C)",
    tip_inspector: "ファイル情報パネル (Ctrl+I)",
    tip_open_default: "既定のアプリで開く (Enter)",
    tip_language: "表示言語を切り替え（既定はシステム言語）",
    tip_fullscreen: "全画面表示",
    tip_exit_fullscreen: "全画面表示を終了",
    tip_close: "プレビューを閉じる (Space / Esc)",
    tip_close_search: "検索バーを閉じる (Esc)",
    tip_expand_all: "すべてのフォルダを展開",
    tip_collapse_all: "すべてのフォルダを折りたたむ",
    tip_copy_path: "フルパスをコピー",
    tip_rotate: "時計回りに 90° 回転",
    tip_checkerboard: "透過チェッカーボード背景を切り替え",
    tip_toggle_tree_hide: "左側のファイルツリーを隠す",
    tip_toggle_tree_show: "左側のファイルツリーを表示",
    tip_html_rendered: "HTML レンダリング表示に切り替え",
    tip_html_source: "HTML ソース表示に切り替え",
    tip_open_browser: "既定のブラウザーで開く",

    search_placeholder: "プレビュー内を検索... (Esc で閉じる)",
    zoom_fit: "自動",
    install_plugin: "プラグインをインストール",
    install_short: "導入",
    empty_prompt: "エクスプローラーでファイルを選択し、スペースキーでプレビューできます。",
    unable_to_preview: "ファイルをプレビューできません",
    inspector_title: "ファイル情報",
    toc_title: "目次",
    toc_empty: "見出しがありません",
    md_rendered: "表示",
    md_source: "ソース",
    md_truncated: "大きな Markdown ファイルのため先頭部分のみ表示しています",
    html_rendered: "表示",
    html_source: "ソース",
    open_in_browser: "ブラウザーで開く",
    expand_all: "すべて展開",
    collapse_all: "すべて折りたたむ",
    split_folder_hint: "フォルダツリー（フォルダで展開、ファイルで右側プレビュー）",

    col_name: "名前",
    col_archive_hint: "アーカイブツリー（フォルダで展開、ファイルで右側プレビュー）",
    col_size: "サイズ",
    col_packed: "圧縮後",
    unit_folders: "フォルダ",
    unit_files: "ファイル",
    unit_items: "項目",
    unit_uncompressed: "展開後",
    unit_matches: "件一致",
    unit_rows: "行",
    sheet_label: "シート",
    empty_spreadsheet: "空のスプレッドシート",
    folder_truncated: "先頭 200 件を表示",
    archive_truncated: "先頭 500 件を表示",
    table_truncated: "先頭 300 行をプレビュー",
    text_excerpt: "一部抜粋",
    text_total: "合計",
    hex_inspection: "16進ダンプ",
    hex_of: "/",
    pdf_no_pages: "レンダリング可能なページがありません",
    pdf_preparing: "PDF ページを準備中...",
    pdf_page: "ページ",
    pdf_truncated_prefix: "（先頭",
    pdf_truncated_suffix: "ページをプレビュー）",
    image_prepare_error: "画像を読み込めませんでした",
    audio_play_hint: "Enter キーまたは「既定のアプリで開く」で再生できます",
    audio_mono: "モノラル",
    audio_stereo: "ステレオ",
    audio_ch: "ch",
    font_weight: "ウェイト",
    font_glyphs: "グリフ",
    font_monospace: "等幅",
    font_proportional: "プロポーショナル",
    font_italic: "イタリック",
    font_upright: "標準",
    font_cjk: "CJK 対応",
    font_latin: "ラテン文字",

    toast_image_copied: "画像をコピーしました",
    toast_pdf_copied: "PDF ページを画像としてコピーしました",
    toast_text_copied: "テキストをコピーしました",
    toast_md_copied: "Markdown をコピーしました",
    toast_hex_copied: "16進ダンプをコピーしました",
    toast_table_copied: "表データをコピーしました (TSV)",
    toast_path_copied: "ファイルパスをコピーしました",
    toast_archive_error: "アーカイブ内の項目をプレビューできません",
    toast_plugin_installed: "プラグインをインストールしました",
    toast_plugin_failed: "プラグインのインストールに失敗しました",
    toast_language_switched: "言語を切り替えました:",

    prop_type: "種類",
    prop_encoding: "文字コード",
    prop_size: "サイズ",
    prop_lines: "読込行数",
    prop_headings: "見出し数",
    prop_blocks: "ブロック数",
    prop_dimensions: "解像度",
    prop_format: "形式",
    prop_entries: "項目数",
    prop_uncompressed: "展開後サイズ",
    prop_compressed: "圧縮後サイズ",
    prop_sheets: "シート数",
    prop_pages: "ページ数",
    prop_family: "ファミリー",
    prop_style: "スタイル",
    prop_glyphs: "グリフ数",
    prop_weight: "ウェイト",
    prop_title: "タイトル",
    prop_artist: "アーティスト",
    prop_album: "アルバム",
    prop_duration: "再生時間",
    prop_sample_rate: "サンプルレート",
    prop_channels: "チャンネル",
    prop_bitrate: "ビットレート",
    prop_folders: "フォルダ数",
    prop_files: "ファイル数",
    prop_path: "パス",

    tray_header: "Glimpse（スペースキーでクイックプレビュー）",
    tray_tip: "Glimpse — スペースキーでクイックプレビュー",
    tray_ready_title: "Glimpse がバックグラウンドで待機中",
    tray_ready_body: "エクスプローラーやデスクトップでファイルを選択し、スペースキーでプレビューできます。",
    tray_autostart: "ログイン時に自動起動",
    tray_plugins: "プラグインフォルダを開く",
    tray_language: "表示言語 (Language)",
    tray_lang_system: "システム言語に従う",
    tray_quit: "Glimpse を終了",
};

const EN: Strings = Strings {
    tip_topmost_on: "Always on top (active — click to disable)",
    tip_topmost_off: "Keep preview floating on top",
    tip_pin_on: "Pinned (stays open — Ctrl+P)",
    tip_pin_off: "Pin window (prevent auto-hide — Ctrl+P)",
    tip_back: "Go back (Esc)",
    tip_prev_page: "Previous page (←)",
    tip_next_page: "Next page (→)",
    tip_prev_file: "Previous file (←)",
    tip_next_file: "Next file (→)",
    tip_zoom_out: "Zoom out (Ctrl+-)",
    tip_zoom_in: "Zoom in (Ctrl+=)",
    tip_zoom_reset: "Reset to fit window (Ctrl+0)",
    tip_md_toc: "Toggle table of contents",
    tip_md_rendered: "Switch to rendered preview",
    tip_md_source: "Switch to Markdown source",
    tip_search: "Find in preview (Ctrl+F)",
    tip_copy: "Copy content (Ctrl+C)",
    tip_inspector: "Toggle file inspector (Ctrl+I)",
    tip_open_default: "Open with default app (Enter)",
    tip_language: "Switch UI language (follows system by default)",
    tip_fullscreen: "Enter fullscreen",
    tip_exit_fullscreen: "Exit fullscreen",
    tip_close: "Close preview (Space / Esc)",
    tip_close_search: "Close search bar (Esc)",
    tip_expand_all: "Expand all folders",
    tip_collapse_all: "Collapse all folders",
    tip_copy_path: "Copy full path",
    tip_rotate: "Rotate 90° clockwise",
    tip_checkerboard: "Toggle transparent checkerboard",
    tip_toggle_tree_hide: "Hide file tree sidebar",
    tip_toggle_tree_show: "Show file tree sidebar",
    tip_html_rendered: "Switch to rendered HTML view",
    tip_html_source: "Switch to HTML source view",
    tip_open_browser: "Open in default browser",

    search_placeholder: "Find in preview... (Esc to close)",
    zoom_fit: "Fit",
    install_plugin: "Install Plugin",
    install_short: "Install",
    empty_prompt: "Select any file in File Explorer and press Space to preview.",
    unable_to_preview: "Unable to preview file",
    inspector_title: "INSPECTOR",
    toc_title: "OUTLINE",
    toc_empty: "No headings found",
    md_rendered: "Rendered",
    md_source: "Source",
    md_truncated: "Markdown preview truncated for large file",
    html_rendered: "Preview",
    html_source: "Source",
    open_in_browser: "Open in Browser",
    expand_all: "Expand all",
    collapse_all: "Collapse all",
    split_folder_hint: "Folder tree (click folder to expand, file to preview)",

    col_name: "Name",
    col_archive_hint: "Archive tree (click folder to toggle, file to preview)",
    col_size: "Size",
    col_packed: "Packed",
    unit_folders: "folder(s)",
    unit_files: "file(s)",
    unit_items: "items",
    unit_uncompressed: "uncompressed",
    unit_matches: "match(es)",
    unit_rows: "row(s)",
    sheet_label: "Sheet",
    empty_spreadsheet: "Empty spreadsheet",
    folder_truncated: "first 200 items",
    archive_truncated: "first 500 entries",
    table_truncated: "preview capped at 300 rows",
    text_excerpt: "Excerpt",
    text_total: "total",
    hex_inspection: "Hex inspection",
    hex_of: "of",
    pdf_no_pages: "PDF contains no renderable pages",
    pdf_preparing: "Preparing PDF page...",
    pdf_page: "Page",
    pdf_truncated_prefix: "(previewing first",
    pdf_truncated_suffix: "pages)",
    image_prepare_error: "Unable to prepare image surface",
    audio_play_hint: "Press Enter or click Open to play in your default audio player",
    audio_mono: "Mono",
    audio_stereo: "Stereo",
    audio_ch: "ch",
    font_weight: "Weight",
    font_glyphs: "glyphs",
    font_monospace: "Monospace",
    font_proportional: "Proportional",
    font_italic: "Italic",
    font_upright: "Upright",
    font_cjk: "CJK Supported",
    font_latin: "Latin",

    toast_image_copied: "Image copied",
    toast_pdf_copied: "PDF page copied as image",
    toast_text_copied: "Text copied",
    toast_md_copied: "Markdown copied",
    toast_hex_copied: "Hex dump copied",
    toast_table_copied: "Table copied as TSV",
    toast_path_copied: "Path copied",
    toast_archive_error: "Cannot preview archive entry",
    toast_plugin_installed: "Plugin installed — ready immediately",
    toast_plugin_failed: "Plugin install failed",
    toast_language_switched: "Language:",

    prop_type: "Type",
    prop_encoding: "Encoding",
    prop_size: "Size",
    prop_lines: "Lines (loaded)",
    prop_headings: "Headings",
    prop_blocks: "Blocks",
    prop_dimensions: "Dimensions",
    prop_format: "Format",
    prop_entries: "Entries",
    prop_uncompressed: "Uncompressed",
    prop_compressed: "Compressed",
    prop_sheets: "Sheets",
    prop_pages: "Pages",
    prop_family: "Family",
    prop_style: "Style",
    prop_glyphs: "Glyphs",
    prop_weight: "Weight",
    prop_title: "Title",
    prop_artist: "Artist",
    prop_album: "Album",
    prop_duration: "Duration",
    prop_sample_rate: "Sample Rate",
    prop_channels: "Channels",
    prop_bitrate: "Bitrate",
    prop_folders: "Folders",
    prop_files: "Files",
    prop_path: "Path",

    tray_header: "Glimpse (Press Space to preview)",
    tray_tip: "Glimpse — Press Space to preview files",
    tray_ready_title: "Glimpse is ready in the background",
    tray_ready_body: "Select any file in File Explorer or Desktop and press Space to preview instantly.",
    tray_autostart: "Start on login",
    tray_plugins: "Open Plugins Folder",
    tray_language: "Language",
    tray_lang_system: "Follow System",
    tray_quit: "Quit Glimpse",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bcp47_and_posix_tags() {
        assert_eq!(Locale::from_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh_Hans_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh-TW"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("zh-Hant-HK"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("ja_JP.UTF-8"), Some(Locale::Ja));
        assert_eq!(Locale::from_tag("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_tag("C"), None);
    }

    #[test]
    fn cycles_through_all_locales() {
        let start = Locale::ZhCn;
        assert_eq!(start.next().next().next().next(), start);
    }

    #[test]
    fn translates_known_property_labels() {
        let zh = Locale::ZhCn.strings();
        assert_eq!(zh.translate_property_label("Encoding"), "编码");
        assert_eq!(zh.translate_property_label("SHA-256"), "SHA-256");
    }
}
