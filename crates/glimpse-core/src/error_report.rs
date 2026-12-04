use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{FileProbe, PluginManifest, PluginRuntime, ProbeError, format_bytes};

/// Core application repository URL used for host/viewer/worker bug reports.
pub const CORE_REPO_URL: &str = "https://github.com/RainVice/glimpse";

/// Maximum characters placed inside a pre-filled GitHub New Issue URL body so
/// OS URL launchers (Win32 `ShellExecuteW` / macOS `open`) and browsers never reject it.
const MAX_ISSUE_URL_BODY_CHARS: usize = 1200;
/// Maximum age (seconds) of a persisted `last-crash.json` before it expires.
const CRASH_REPORT_MAX_AGE_SECS: u64 = 300;
/// Maximum characters retained in `details` to keep IPC packets & crash logs bounded.
const MAX_DETAILS_CHARS: usize = 16_384;

/// Operating-system level restriction that prevented reading a target file (not an app or plugin bug).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemBlockReason {
    /// Windows Defender / third-party antivirus filter driver blocked reading (`os error 225` / `226`).
    AntivirusBlocked,
    /// OS rejected read access due to file or ACL permissions (`PermissionDenied` / `os error 5`).
    PermissionDenied,
    /// Another process holds an exclusive lock (`os error 32` / `33`).
    FileLocked,
    /// Target path disappeared (moved, renamed, or deleted).
    NotFound,
}

impl SystemBlockReason {
    /// Classifies an [`std::io::Error`] if it represents a known OS-level file access restriction.
    pub fn from_io_error(err: &std::io::Error) -> Option<Self> {
        match err.raw_os_error() {
            // Win32 ERROR_VIRUS_INFECTED (225) / ERROR_VIRUS_DELETED (226)
            Some(225 | 226) => return Some(Self::AntivirusBlocked),
            // Win32 ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)
            Some(32 | 33) => return Some(Self::FileLocked),
            // Win32 ERROR_ACCESS_DENIED (5)
            Some(5) => return Some(Self::PermissionDenied),
            _ => {}
        }
        match err.kind() {
            std::io::ErrorKind::PermissionDenied => Some(Self::PermissionDenied),
            std::io::ErrorKind::NotFound => Some(Self::NotFound),
            _ => None,
        }
    }

    /// Fallback classifier for error chains whose OS error code was flattened into text.
    pub fn from_error_text(text: &str) -> Option<Self> {
        if text.contains("(os error 225)") || text.contains("(os error 226)") {
            Some(Self::AntivirusBlocked)
        } else if text.contains("(os error 32)") || text.contains("(os error 33)") {
            Some(Self::FileLocked)
        } else {
            None
        }
    }
}

/// Origin of a preview/decode/render failure, used to route bug reports to the right repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorSource {
    Core {
        component: String,
    },
    Plugin {
        id: String,
        name: String,
        version: String,
        runtime: Option<PluginRuntime>,
        repository: Option<String>,
    },
    SystemBlocked {
        reason: SystemBlockReason,
    },
}

impl ErrorSource {
    pub fn from_manifest(manifest: &PluginManifest) -> Self {
        Self::Plugin {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            runtime: Some(manifest.runtime),
            repository: manifest.repository.clone(),
        }
    }

    pub fn is_core(&self) -> bool {
        matches!(self, Self::Core { .. })
    }

    pub fn is_system_blocked(&self) -> bool {
        matches!(self, Self::SystemBlocked { .. })
    }
}

/// Resolved destination repository for filing an issue about a [`PreviewErrorInfo`].
/// Official and third-party plugins are treated identically via their declared `manifest.repository`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueTarget {
    CoreRepo {
        url: String,
    },
    PluginRepo {
        url: String,
        plugin_id: String,
        plugin_name: String,
    },
    PluginNoRepo {
        plugin_id: String,
        plugin_name: String,
    },
    SystemBlocked {
        reason: SystemBlockReason,
    },
}

impl IssueTarget {
    pub fn repo_url(&self) -> Option<&str> {
        match self {
            Self::CoreRepo { url } | Self::PluginRepo { url, .. } => Some(url.as_str()),
            Self::PluginNoRepo { .. } | Self::SystemBlocked { .. } => None,
        }
    }
}

/// Structured, serializable error diagnostic carried from `glimpse-plugin` / `glimpse-worker` /
/// `glimpse-viewer` UI error boundaries into the viewer's Error Diagnostic Panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewErrorInfo {
    pub source: ErrorSource,
    pub summary: String,
    pub details: String,
    pub file_name: Option<String>,
    pub file_extension: Option<String>,
    pub file_size: Option<u64>,
    pub target_path: Option<PathBuf>,
    pub app_version: String,
    pub os: String,
    pub arch: String,
    pub can_fallback_hex: bool,
    pub recovered_from_crash: bool,
    pub timestamp_secs: u64,
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n... [truncated]");
    out
}

/// Validates and normalizes an HTTP(S) repository URL from plugin manifests.
pub fn normalize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return None;
    }
    let cleaned = trimmed.trim_end_matches('/');
    let cleaned = cleaned.strip_suffix(".git").unwrap_or(cleaned);
    if cleaned.len() <= "https://a".len() {
        return None;
    }
    Some(cleaned.to_string())
}

impl PreviewErrorInfo {
    fn with_source(
        source: ErrorSource,
        summary: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        Self {
            source,
            summary: summary.into(),
            details: truncate_chars(&details.into(), MAX_DETAILS_CHARS),
            file_name: None,
            file_extension: None,
            file_size: None,
            target_path: None,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            can_fallback_hex: false,
            recovered_from_crash: false,
            timestamp_secs: unix_timestamp_secs(),
        }
    }

    pub fn core(
        component: impl Into<String>,
        summary: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        Self::with_source(
            ErrorSource::Core {
                component: component.into(),
            },
            summary,
            details,
        )
    }

    pub fn from_plugin(
        manifest: &PluginManifest,
        summary: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        Self::with_source(ErrorSource::from_manifest(manifest), summary, details)
    }

    pub fn system_blocked(
        reason: SystemBlockReason,
        summary: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        Self::with_source(ErrorSource::SystemBlocked { reason }, summary, details)
    }

    /// Inspects an `anyhow::Error` chain for OS-level file access blocks (Windows Defender
    /// `os error 225/226`, permissions, sharing lock, or missing path) so system blocks are
    /// presented calmly instead of being misattributed as Glimpse Core bugs.
    pub fn from_anyhow_or_core(component: impl Into<String>, err: &anyhow::Error) -> Self {
        let summary = err.to_string();
        let details = format!("{err:#}");

        let mut detected: Option<SystemBlockReason> = None;
        for cause in err.chain() {
            if let Some(probe_err) = cause.downcast_ref::<ProbeError>() {
                match probe_err {
                    ProbeError::NotFound(_) => {
                        detected = Some(SystemBlockReason::NotFound);
                        break;
                    }
                    ProbeError::Io { source, .. } => {
                        if let Some(reason) = SystemBlockReason::from_io_error(source) {
                            detected = Some(reason);
                            break;
                        }
                    }
                }
            } else if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
                && let Some(reason) = SystemBlockReason::from_io_error(io_err)
            {
                detected = Some(reason);
                break;
            }
        }
        if detected.is_none() {
            detected = SystemBlockReason::from_error_text(&details)
                .or_else(|| SystemBlockReason::from_error_text(&summary));
        }

        if let Some(reason) = detected {
            Self::system_blocked(reason, summary, details)
        } else {
            Self::core(component, summary, details)
        }
    }

    pub fn with_probe(mut self, probe: &FileProbe) -> Self {
        self.file_name = Some(probe.file_name.clone());
        self.file_extension = probe.extension.clone();
        self.file_size = Some(probe.file_size);
        self.target_path = Some(probe.path.clone());
        self.can_fallback_hex = !probe.is_dir && !self.source.is_system_blocked();
        self
    }

    pub fn with_path(mut self, path: &Path) -> Self {
        self.target_path = Some(path.to_path_buf());
        if self.file_name.is_none() {
            self.file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty());
        }
        if self.file_extension.is_none() {
            self.file_extension = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .filter(|e| !e.is_empty());
        }
        if let Ok(meta) = fs::metadata(path) {
            if self.file_size.is_none() {
                self.file_size = Some(meta.len());
            }
            self.can_fallback_hex = meta.is_file() && !self.source.is_system_blocked();
        }
        self
    }

    pub fn with_recovered_from_crash(mut self, recovered: bool) -> Self {
        self.recovered_from_crash = recovered;
        self
    }

    /// Resolves which repository should receive the bug report for this error.
    pub fn issue_target(&self) -> IssueTarget {
        match &self.source {
            ErrorSource::Core { .. } => IssueTarget::CoreRepo {
                url: CORE_REPO_URL.to_string(),
            },
            ErrorSource::Plugin {
                id,
                name,
                repository,
                ..
            } => {
                if let Some(repo) = repository.as_deref().and_then(normalize_http_url) {
                    IssueTarget::PluginRepo {
                        url: repo,
                        plugin_id: id.clone(),
                        plugin_name: name.clone(),
                    }
                } else {
                    IssueTarget::PluginNoRepo {
                        plugin_id: id.clone(),
                        plugin_name: name.clone(),
                    }
                }
            }
            ErrorSource::SystemBlocked { reason } => IssueTarget::SystemBlocked { reason: *reason },
        }
    }

    /// Formats a clean, privacy-conscious Markdown bug report ready for clipboard / GitHub Issues.
    /// Deliberately omits the full local directory path so users never leak personal folders.
    pub fn to_markdown_report(&self) -> String {
        let mut out = String::with_capacity(512);
        let _ = writeln!(&mut out, "### Glimpse Error Report");
        let _ = writeln!(&mut out);
        match &self.source {
            ErrorSource::Core { component } => {
                let _ = writeln!(&mut out, "- **Source**: Glimpse Core (`{component}`)");
            }
            ErrorSource::Plugin {
                id,
                name,
                version,
                runtime,
                repository,
            } => {
                let rt = runtime
                    .map(|r| format!("{r:?}"))
                    .unwrap_or_else(|| "Unknown".to_string());
                let _ = writeln!(
                    &mut out,
                    "- **Source**: Plugin `{name}` (`{id}` v{version}, runtime: `{rt}`)"
                );
                if let Some(repo) = repository.as_deref().and_then(normalize_http_url) {
                    let _ = writeln!(&mut out, "- **Plugin Repository**: {repo}");
                }
            }
            ErrorSource::SystemBlocked { reason } => {
                let _ = writeln!(&mut out, "- **Source**: OS / System (`{reason:?}`)");
            }
        }
        let _ = writeln!(
            &mut out,
            "- **Glimpse Version**: `{}` ({}/{})",
            self.app_version, self.os, self.arch
        );
        if let Some(name) = &self.file_name {
            let ext = self
                .file_extension
                .as_deref()
                .map(|e| format!(".{e}"))
                .unwrap_or_else(|| "none".to_string());
            let size = self
                .file_size
                .map(format_bytes)
                .unwrap_or_else(|| "unknown".to_string());
            let _ = writeln!(
                &mut out,
                "- **File**: `{name}` (ext: `{ext}`, size: {size})"
            );
        }
        if self.recovered_from_crash {
            let _ = writeln!(
                &mut out,
                "- **Crash Recovery**: Captured from previous viewer crash"
            );
        }
        let _ = writeln!(&mut out);
        let _ = writeln!(&mut out, "#### Error Summary");
        let _ = writeln!(&mut out, "{}", self.summary.trim());

        let trimmed_details = self.details.trim();
        if !trimmed_details.is_empty() && trimmed_details != self.summary.trim() {
            let _ = writeln!(&mut out);
            let _ = writeln!(&mut out, "#### Technical Details");
            let _ = writeln!(&mut out, "```text");
            let _ = writeln!(&mut out, "{trimmed_details}");
            let _ = writeln!(&mut out, "```");
        }
        out
    }

    /// Formats a concise plain-text diagnostic view suitable for display inside the viewer panel.
    pub fn display_log_text(&self) -> String {
        let mut out = String::with_capacity(512);
        match &self.source {
            ErrorSource::Core { component } => {
                let _ = writeln!(&mut out, "Source:   Glimpse Core ({component})");
            }
            ErrorSource::Plugin {
                id,
                name,
                version,
                runtime,
                ..
            } => {
                let rt = runtime
                    .map(|r| format!("{r:?}"))
                    .unwrap_or_else(|| "Unknown".to_string());
                let _ = writeln!(&mut out, "Source:   Plugin {name} ({id} v{version}, {rt})");
            }
            ErrorSource::SystemBlocked { reason } => {
                let _ = writeln!(&mut out, "Source:   OS / System ({reason:?})");
            }
        }
        let _ = writeln!(
            &mut out,
            "Runtime:  Glimpse {} ({}/{})",
            self.app_version, self.os, self.arch
        );
        if let Some(name) = &self.file_name {
            let size = self
                .file_size
                .map(format_bytes)
                .unwrap_or_else(|| "unknown".to_string());
            let _ = writeln!(&mut out, "File:     {name} ({size})");
        }
        let _ = writeln!(&mut out, "Summary:  {}", self.summary.trim());
        let trimmed_details = self.details.trim();
        if !trimmed_details.is_empty() && trimmed_details != self.summary.trim() {
            let _ = writeln!(&mut out);
            let _ = write!(&mut out, "{trimmed_details}");
        }
        out
    }

    /// Builds a safe, pre-filled GitHub New Issue URL for the attributed repository,
    /// returning `None` for third-party plugins without a repository URL or OS-level blocks.
    pub fn issue_url(&self) -> Option<String> {
        let repo = self.issue_target().repo_url()?.to_string();

        let title = self.suggested_issue_title();
        let full_body = self.to_markdown_report();
        let body = if full_body.chars().count() > MAX_ISSUE_URL_BODY_CHARS {
            let mut short: String = full_body.chars().take(MAX_ISSUE_URL_BODY_CHARS).collect();
            short.push_str(
                "\n```\n\n_(Log truncated for URL length — click \"Copy Error Log\" in Glimpse and paste full details here.)_",
            );
            short
        } else {
            full_body
        };

        let lower = repo.to_ascii_lowercase();
        if lower.contains("/issues") {
            return Some(repo);
        }

        if lower.starts_with("https://github.com/") || lower.starts_with("http://github.com/") {
            Some(format!(
                "{repo}/issues/new?title={}&body={}",
                percent_encode(&title),
                percent_encode(&body),
            ))
        } else {
            Some(format!("{repo}/issues/new"))
        }
    }

    fn suggested_issue_title(&self) -> String {
        let prefix = match &self.source {
            ErrorSource::Core { component } => format!("[{component}]"),
            ErrorSource::Plugin { id, .. } => format!("[{id}]"),
            ErrorSource::SystemBlocked { reason } => format!("[system:{reason:?}]"),
        };
        let ext_part = self
            .file_extension
            .as_deref()
            .map(|e| format!(" (.{e})"))
            .unwrap_or_default();
        let first_line = self
            .summary
            .lines()
            .next()
            .unwrap_or("Preview failed")
            .trim();
        let short_summary: String = first_line.chars().take(72).collect();
        format!("{prefix} Preview error{ext_part}: {short_summary}")
    }

    /// Returns the OS-standard path for persisting the latest uncaught crash report.
    pub fn crash_log_path() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                return PathBuf::from(local)
                    .join("Glimpse")
                    .join("logs")
                    .join("last-crash.json");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Logs")
                    .join("Glimpse")
                    .join("last-crash.json");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("glimpse")
                .join("last-crash.json");
        }
        std::env::temp_dir().join("glimpse").join("last-crash.json")
    }

    /// Persists this error report to disk (used by the global panic hook).
    pub fn save_crash_report(&self) -> std::io::Result<()> {
        self.save_crash_report_to(&Self::crash_log_path())
    }

    pub fn save_crash_report_to(&self, log_path: &Path) -> std::io::Result<()> {
        if let Some(parent) = log_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut copy = self.clone();
        copy.recovered_from_crash = true;
        if copy.timestamp_secs == 0 {
            copy.timestamp_secs = unix_timestamp_secs();
        }
        let json = serde_json::to_vec_pretty(&copy)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        fs::write(log_path, json)
    }

    /// Consumes a recent persisted crash report if it matches `target_path`,
    /// removing the file immediately so retrying does not loop forever.
    pub fn take_matching_crash_report(target_path: &Path) -> Option<Self> {
        Self::take_matching_crash_report_from(&Self::crash_log_path(), target_path)
    }

    pub fn take_matching_crash_report_from(log_path: &Path, target_path: &Path) -> Option<Self> {
        let raw = fs::read(log_path).ok()?;
        let parsed: Self = match serde_json::from_slice(&raw) {
            Ok(report) => report,
            Err(_) => {
                let _ = fs::remove_file(log_path);
                return None;
            }
        };
        let now = unix_timestamp_secs();
        if parsed.timestamp_secs > 0
            && now.saturating_sub(parsed.timestamp_secs) > CRASH_REPORT_MAX_AGE_SECS
        {
            let _ = fs::remove_file(log_path);
            return None;
        }
        if parsed.target_path.as_deref() == Some(target_path) {
            let _ = fs::remove_file(log_path);
            return Some(parsed.with_recovered_from_crash(true));
        }
        None
    }
}

/// RFC 3986 percent-encoding for URL query parameters.
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(id: &str, name: &str, repository: Option<&str>) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            name: name.into(),
            version: "0.2.0".into(),
            description: String::new(),
            repository: repository.map(str::to_string),
            runtime: PluginRuntime::Native,
            entry: "plugin.dll".into(),
            entry_windows: None,
            entry_macos: None,
            capabilities: vec![crate::CapabilityDecl {
                name: crate::cap::PREVIEW_OPEN.into(),
                priority: 60,
                target: crate::TargetMatchKind::File,
                extensions: vec!["demo".into()],
                mime_prefixes: Vec::new(),
                fallback: false,
            }],
            permissions: Vec::new(),
        }
    }

    #[test]
    fn routes_issues_uniformly_via_declared_repository() {
        let core_err = PreviewErrorInfo::core("glimpse-viewer", "minimap panic", "stack trace");
        assert_eq!(
            core_err.issue_target(),
            IssueTarget::CoreRepo {
                url: CORE_REPO_URL.to_string()
            }
        );
        let core_url = core_err.issue_url().unwrap();
        assert!(core_url.starts_with("https://github.com/RainVice/glimpse/issues/new?title="));
        assert!(core_url.contains("&body="));

        let plugin_with_repo = sample_manifest(
            "com.acme.cad",
            "Acme CAD",
            Some("https://github.com/acme/glimpse-cad.git/"),
        );
        let tp_err = PreviewErrorInfo::from_plugin(&plugin_with_repo, "bad mesh", "eof");
        assert_eq!(
            tp_err.issue_target(),
            IssueTarget::PluginRepo {
                url: "https://github.com/acme/glimpse-cad".into(),
                plugin_id: "com.acme.cad".into(),
                plugin_name: "Acme CAD".into(),
            }
        );
        assert!(
            tp_err
                .issue_url()
                .unwrap()
                .starts_with("https://github.com/acme/glimpse-cad/issues/new?title=")
        );

        let plugin_no_repo = sample_manifest("com.acme.secret", "Secret Viewer", None);
        let no_repo_err = PreviewErrorInfo::from_plugin(&plugin_no_repo, "boom", "trace");
        assert_eq!(
            no_repo_err.issue_target(),
            IssueTarget::PluginNoRepo {
                plugin_id: "com.acme.secret".into(),
                plugin_name: "Secret Viewer".into(),
            }
        );
        assert!(no_repo_err.issue_url().is_none());
    }

    #[test]
    fn markdown_report_omits_full_local_directory_path() {
        let mut err = PreviewErrorInfo::core("glimpse-viewer", "failed", "details");
        err.target_path = Some(PathBuf::from("/Users/alice/Private/secret.json"));
        err.file_name = Some("secret.json".into());
        err.file_extension = Some("json".into());
        err.file_size = Some(4096);

        let md = err.to_markdown_report();
        assert!(md.contains("`secret.json`"));
        assert!(!md.contains("/Users/alice/Private"));
    }

    #[test]
    fn percent_encodes_reserved_and_utf8_characters() {
        assert_eq!(
            percent_encode("a&b=c d+中文"),
            "a%26b%3Dc%20d%2B%E4%B8%AD%E6%96%87"
        );
    }

    #[test]
    fn crash_report_round_trips_and_consumes_only_matching_path() {
        let tmp_dir =
            std::env::temp_dir().join(format!("glimpse-crash-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let log_path = tmp_dir.join("last-crash.json");
        let target = PathBuf::from("/tmp/sample-crash.json");
        let other = PathBuf::from("/tmp/other.json");

        let mut report = PreviewErrorInfo::core("glimpse-viewer", "panic", "backtrace");
        report.target_path = Some(target.clone());
        report.save_crash_report_to(&log_path).unwrap();

        // Non-matching path must NOT consume the crash log.
        assert!(PreviewErrorInfo::take_matching_crash_report_from(&log_path, &other).is_none());
        assert!(log_path.exists());

        // Matching path consumes and deletes the crash log cleanly.
        let loaded = PreviewErrorInfo::take_matching_crash_report_from(&log_path, &target).unwrap();
        assert!(loaded.recovered_from_crash);
        assert_eq!(loaded.summary, "panic");
        assert!(!log_path.exists());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn classifies_antivirus_and_permission_io_errors_as_system_blocked() {
        let av_err: anyhow::Error = ProbeError::Io {
            path: PathBuf::from("HEU_KMS.zip"),
            source: std::io::Error::from_raw_os_error(225),
        }
        .into();
        let info = PreviewErrorInfo::from_anyhow_or_core("glimpse-viewer", &av_err);
        assert_eq!(
            info.issue_target(),
            IssueTarget::SystemBlocked {
                reason: SystemBlockReason::AntivirusBlocked
            }
        );
        assert!(info.issue_url().is_none());
        assert!(!info.can_fallback_hex);

        let perm_err: anyhow::Error =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied").into();
        let perm_info = PreviewErrorInfo::from_anyhow_or_core("glimpse-worker", &perm_err);
        assert_eq!(
            perm_info.issue_target(),
            IssueTarget::SystemBlocked {
                reason: SystemBlockReason::PermissionDenied
            }
        );
        assert!(perm_info.issue_url().is_none());
    }
}
