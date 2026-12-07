use std::{cmp::Ordering, collections::HashMap};

use serde::{Deserialize, Serialize};

use crate::Locale;

/// Zero-rate-limit CDN manifest URL for stable Glimpse core releases.
pub const DEFAULT_APP_UPDATE_MANIFEST_URL: &str =
    "https://github.com/RainVice/glimpse/releases/latest/download/update-manifest.json";

/// GitHub Releases API endpoint used as fallback (and for prerelease channels such as alpha/beta).
pub const DEFAULT_APP_RELEASES_API_URL: &str =
    "https://api.github.com/repos/RainVice/glimpse/releases?per_page=10";

/// Official plugin marketplace index published automatically to the `index` branch.
pub const DEFAULT_PLUGIN_INDEX_URL: &str =
    "https://raw.githubusercontent.com/RainVice/glimpse-plugin/index/index.json";

/// Current compile-time version of Glimpse Core.
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Returns `true` when `ver` carries a semver pre-release suffix (e.g. `1.0.0-alpha.1`).
pub fn is_prerelease(ver: &str) -> bool {
    ver.trim().trim_start_matches('v').contains('-')
}

/// Compares two SemVer strings (`1.0.0-alpha.1 < 1.0.0-alpha.2 < 1.0.0-beta.1 < 1.0.0 < 1.0.1`).
///
/// Numeric dot-separated prerelease identifiers are compared numerically (`alpha.2 < alpha.10`).
pub fn compare_semver(a: &str, b: &str) -> Ordering {
    let (amaj, amin, apat, apre) = parse_semver(a);
    let (bmaj, bmin, bpat, bpre) = parse_semver(b);

    (amaj, amin, apat).cmp(&(bmaj, bmin, bpat)).then_with(|| {
        match (apre.is_empty(), bpre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater, // 1.0.0 > 1.0.0-alpha.1
            (false, true) => Ordering::Less,
            (false, false) => compare_prerelease(apre, bpre),
        }
    })
}

fn parse_semver(ver: &str) -> (u64, u64, u64, &str) {
    let trimmed = ver.trim().trim_start_matches('v');
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, p),
        None => (without_build, ""),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch, pre)
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Downloadable release binary/archive entry with optional SHA-256 verification digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: Option<String>,
}

/// Structured update manifest uploaded alongside every Glimpse GitHub Release (`update-manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateManifest {
    #[serde(default = "default_schema_v1")]
    pub schema_version: u32,
    pub version: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub notes_url: Option<String>,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub windows_x64_installer: Option<ReleaseAsset>,
    #[serde(default)]
    pub windows_x64_portable: Option<ReleaseAsset>,
    #[serde(default)]
    pub macos_arm64_dmg: Option<ReleaseAsset>,
}

const fn default_schema_v1() -> u32 {
    1
}

/// Single plugin entry inside the remote plugin marketplace `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryPluginEntry {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub name_i18n: HashMap<String, String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub description_i18n: HashMap<String, String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub bundled: bool,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub release_tag: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub min_glimpse_version: Option<String>,
    #[serde(default)]
    pub targets: HashMap<String, ReleaseAsset>,
}

impl RegistryPluginEntry {
    /// Returns the best localized display name for `locale`.
    pub fn localized_name(&self, locale: Locale) -> &str {
        let tag = locale.to_config_tag();
        if let Some(v) = self.name_i18n.get(tag)
            && !v.trim().is_empty()
        {
            return v;
        }
        if let Some(v) = self.name.as_deref()
            && !v.trim().is_empty()
        {
            return v;
        }
        &self.id
    }

    /// Returns the best localized description for `locale`.
    pub fn localized_description(&self, locale: Locale) -> &str {
        let tag = locale.to_config_tag();
        if let Some(v) = self.description_i18n.get(tag)
            && !v.trim().is_empty()
        {
            return v;
        }
        if let Some(v) = self.description_i18n.get("en")
            && !v.trim().is_empty()
        {
            return v;
        }
        self.description.as_deref().unwrap_or("")
    }

    /// Resolves the downloadable `.glimpseplugin` asset matching the current host OS/arch.
    pub fn current_platform_asset(&self) -> Option<&ReleaseAsset> {
        let target_key = current_plugin_target_key();
        self.targets
            .get(target_key)
            .or_else(|| self.targets.get("universal"))
    }
}

/// Platform key used in `index.json`'s `targets` map.
pub const fn current_plugin_target_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        "universal"
    }
}

/// Top-level remote marketplace catalog (`index.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRegistryIndex {
    #[serde(default = "default_schema_v1")]
    pub schema_version: u32,
    #[serde(default)]
    pub generated_at: Option<String>,
    #[serde(default)]
    pub plugins: Vec<RegistryPluginEntry>,
}

/// Summary of an available plugin upgrade comparing local manifest vs remote catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUpdateInfo {
    pub id: String,
    pub name: String,
    pub current_version: String,
    pub latest_version: String,
    pub asset: ReleaseAsset,
}

/// Which sidebar view the standalone Plugin Manager window should focus when opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginManagerTab {
    #[default]
    Installed,
    Updates,
    Marketplace,
    Settings,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_including_prereleases() {
        assert_eq!(
            compare_semver("1.0.0-alpha.1", "1.0.0-alpha.2"),
            Ordering::Less
        );
        assert_eq!(
            compare_semver("1.0.0-alpha.2", "1.0.0-alpha.10"),
            Ordering::Less
        );
        assert_eq!(compare_semver("1.0.0-alpha.1", "1.0.0"), Ordering::Less);
        assert_eq!(compare_semver("v1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_semver("1.0.1", "1.0.0"), Ordering::Greater);
        assert!(is_prerelease("1.0.0-alpha.1"));
        assert!(!is_prerelease("1.0.0"));
    }
}
