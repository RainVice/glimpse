use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    AppUpdateManifest, CORE_REPO_URL, CURRENT_APP_VERSION, DEFAULT_APP_RELEASES_API_URL,
    DEFAULT_APP_UPDATE_MANIFEST_URL, DEFAULT_PLUGIN_INDEX_URL, Locale, PluginManifest,
    PluginRegistryIndex, PluginUpdateInfo, ReleaseAsset, compare_semver, default_plugins_dir,
    is_prerelease, portable_root_dir,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const USER_AGENT: &str = concat!("Glimpse/", env!("CARGO_PKG_VERSION"));
const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACKAGE_BYTES: u64 = 256 * 1024 * 1024;

/// Outcome of launching a verified Glimpse core update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppUpdateLaunch {
    /// Downloaded, SHA-256 verified, and spawned the detached native installer.
    InstallerStarted,
    /// Portable build or platform without an auto-installer: caller should open this release URL.
    OpenReleasePage(String),
}

/// Result of checking for a newer Glimpse core release.
#[derive(Debug, Clone)]
pub enum AppUpdateCheck {
    NotModified,
    UpToDate,
    Available {
        manifest: Box<AppUpdateManifest>,
        etag: Option<String>,
    },
}

/// Result of fetching the remote plugin marketplace catalog (`index.json`).
#[derive(Debug, Clone)]
pub enum RegistryFetchResult {
    NotModified,
    Updated {
        index: PluginRegistryIndex,
        etag: Option<String>,
    },
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .build()
        .into()
}

fn validate_https_url(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        bail!("refusing to fetch non-HTTP(S) URL: {trimmed}");
    }
    Ok(())
}

/// Fetches raw bytes over HTTP(S) with a strict upper bound (used for remote Markdown images, etc.).
pub fn fetch_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    validate_https_url(url)?;
    let agent = build_agent(METADATA_TIMEOUT);
    let mut resp = agent
        .get(url)
        .call()
        .with_context(|| format!("HTTP GET failed for {url}"))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("HTTP {status} for {url}");
    }
    let mut out = Vec::new();
    let mut limited = resp.body_mut().as_reader().take(max_bytes as u64 + 1);
    limited.read_to_end(&mut out)?;
    if out.len() > max_bytes {
        bail!("remote payload exceeded limit of {max_bytes} bytes");
    }
    Ok(out)
}

/// Streams a remote file to `dest_path` atomically (via `.part` staging) and computes/verifies
/// its lowercase hex SHA-256 digest when `expected_sha256` is supplied.
pub fn download_verified_to_file(
    url: &str,
    dest_path: &Path,
    expected_sha256: Option<&str>,
) -> Result<String> {
    validate_https_url(url)?;
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let part_path = dest_path.with_extension(format!(
        "{}.part",
        dest_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
    ));
    let _ = fs::remove_file(&part_path);

    let agent = build_agent(DOWNLOAD_TIMEOUT);
    let mut resp = agent
        .get(url)
        .call()
        .with_context(|| format!("failed to download {url}"))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("download failed with HTTP {status} for {url}");
    }

    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    {
        let mut out = File::create(&part_path)
            .with_context(|| format!("failed to create staging file {}", part_path.display()))?;
        let mut reader = resp.body_mut().as_reader();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_PACKAGE_BYTES {
                let _ = fs::remove_file(&part_path);
                bail!("download exceeded maximum allowed size ({MAX_PACKAGE_BYTES} bytes)");
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
    }

    let actual_hex = encode_hex_lower(&hasher.finalize());
    if let Some(expected) = expected_sha256 {
        let norm_expected = expected.trim().to_ascii_lowercase();
        if !norm_expected.is_empty() && actual_hex != norm_expected {
            let _ = fs::remove_file(&part_path);
            bail!("SHA-256 verification failed (expected {norm_expected}, got {actual_hex})");
        }
    }

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(&part_path, dest_path).with_context(|| {
        format!(
            "failed to finalize downloaded file to {}",
            dest_path.display()
        )
    })?;
    Ok(actual_hex)
}

/// Checks whether a newer Glimpse release exists.
///
/// - On stable builds (`1.0.0`), queries the zero-rate-limit CDN `update-manifest.json` first.
/// - On pre-release builds (`1.0.0-alpha.1`), queries the GitHub Releases feed so newer alpha,
///   beta, and final stable releases are all discovered automatically.
pub fn check_app_update(current_version: &str, etag: Option<&str>) -> Result<AppUpdateCheck> {
    let allow_prerelease = is_prerelease(current_version);
    if !allow_prerelease
        && let Ok(res) =
            fetch_manifest_direct(DEFAULT_APP_UPDATE_MANIFEST_URL, current_version, etag)
    {
        return Ok(res);
    }
    fetch_app_update_from_github_api(current_version, allow_prerelease, etag)
}

/// Convenience wrapper checking against the compile-time [`CURRENT_APP_VERSION`].
pub fn check_current_app_update(etag: Option<&str>) -> Result<AppUpdateCheck> {
    check_app_update(CURRENT_APP_VERSION, etag)
}

/// Downloads, SHA-256 verifies, and launches a detached native installer for `manifest` on
/// installed Windows builds, or returns the release page URL for portable / macOS builds.
pub fn launch_app_update_installer(manifest: &AppUpdateManifest) -> Result<AppUpdateLaunch> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        if portable_root_dir().is_none()
            && let Some(installer) = &manifest.windows_x64_installer
        {
            let dest = std::env::temp_dir()
                .join("GlimpseUpdate")
                .join(format!("Glimpse-Setup-v{}-x64.exe", manifest.version));
            download_verified_to_file(&installer.url, &dest, installer.sha256.as_deref())?;
            std::process::Command::new(&dest)
                .args(["/SILENT", "/NORESTART", "/GLIMPSE_UPDATE=1"])
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
                .spawn()
                .with_context(|| format!("failed to launch installer {}", dest.display()))?;
            return Ok(AppUpdateLaunch::InstallerStarted);
        }
    }

    let _ = portable_root_dir();
    let release_page = manifest
        .notes_url
        .clone()
        .unwrap_or_else(|| format!("{CORE_REPO_URL}/releases"));
    Ok(AppUpdateLaunch::OpenReleasePage(release_page))
}

fn fetch_manifest_direct(
    url: &str,
    current_version: &str,
    etag: Option<&str>,
) -> Result<AppUpdateCheck> {
    let agent = build_agent(METADATA_TIMEOUT);
    let mut req = agent.get(url);
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    let mut resp = req.call()?;
    let status = resp.status().as_u16();
    if status == 304 {
        return Ok(AppUpdateCheck::NotModified);
    }
    if !(200..300).contains(&status) {
        bail!("update manifest returned HTTP {status}");
    }
    let next_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let mut raw = String::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_METADATA_BYTES)
        .read_to_string(&mut raw)?;
    let manifest: AppUpdateManifest =
        serde_json::from_str(&raw).context("failed to parse update-manifest.json")?;
    if compare_semver(&manifest.version, current_version).is_gt() {
        Ok(AppUpdateCheck::Available {
            manifest: Box::new(manifest),
            etag: next_etag,
        })
    } else {
        Ok(AppUpdateCheck::UpToDate)
    }
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

fn fetch_app_update_from_github_api(
    current_version: &str,
    allow_prerelease: bool,
    etag: Option<&str>,
) -> Result<AppUpdateCheck> {
    let agent = build_agent(METADATA_TIMEOUT);
    let mut req = agent
        .get(DEFAULT_APP_RELEASES_API_URL)
        .header("Accept", "application/vnd.github+json");
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    let mut resp = req.call().context("failed to query GitHub Releases")?;
    let status = resp.status().as_u16();
    if status == 304 {
        return Ok(AppUpdateCheck::NotModified);
    }
    if !(200..300).contains(&status) {
        bail!("GitHub Releases API returned HTTP {status}");
    }
    let next_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let mut raw = String::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_METADATA_BYTES)
        .read_to_string(&mut raw)?;
    let releases: Vec<GhRelease> =
        serde_json::from_str(&raw).context("failed to parse GitHub Releases JSON")?;

    let best = releases
        .into_iter()
        .filter(|r| !r.draft && (allow_prerelease || !r.prerelease))
        .max_by(|a, b| compare_semver(&a.tag_name, &b.tag_name));

    let Some(rel) = best else {
        return Ok(AppUpdateCheck::UpToDate);
    };

    let version = rel.tag_name.trim_start_matches('v').to_string();
    if !compare_semver(&version, current_version).is_gt() {
        return Ok(AppUpdateCheck::UpToDate);
    }

    // Prefer the structured `update-manifest.json` asset attached to this release when available.
    if let Some(manifest_asset) = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("update-manifest.json"))
        && let Ok(bytes) = fetch_bytes(
            &manifest_asset.browser_download_url,
            MAX_METADATA_BYTES as usize,
        )
        && let Ok(manifest) = serde_json::from_slice::<AppUpdateManifest>(&bytes)
    {
        return Ok(AppUpdateCheck::Available {
            manifest: Box::new(manifest),
            etag: next_etag,
        });
    }

    // Fallback: synthesize manifest directly from attached release assets + optional `.sha256` files.
    let mut sha_map: HashMap<String, String> = HashMap::new();
    for asset in &rel.assets {
        if let Some(target_name) = asset.name.strip_suffix(".sha256")
            && let Ok(bytes) = fetch_bytes(&asset.browser_download_url, 4096)
            && let Ok(txt) = String::from_utf8(bytes)
            && let Some(digest) = txt.split_whitespace().next()
            && digest.len() == 64
        {
            sha_map.insert(target_name.to_string(), digest.to_ascii_lowercase());
        }
    }

    let find_asset = |predicate: &dyn Fn(&str) -> bool| -> Option<ReleaseAsset> {
        rel.assets
            .iter()
            .find(|a| predicate(&a.name))
            .map(|a| ReleaseAsset {
                url: a.browser_download_url.clone(),
                size: a.size,
                sha256: sha_map.get(&a.name).cloned(),
            })
    };

    let manifest = AppUpdateManifest {
        schema_version: 1,
        version,
        prerelease: rel.prerelease,
        published_at: rel.published_at,
        notes_url: rel.html_url,
        release_notes: rel.body,
        windows_x64_installer: find_asset(&|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".exe") && lower.contains("setup")
        }),
        windows_x64_portable: find_asset(&|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".zip") && lower.contains("portable")
        }),
        macos_arm64_dmg: find_asset(&|n| n.to_ascii_lowercase().ends_with(".dmg")),
    };

    Ok(AppUpdateCheck::Available {
        manifest: Box::new(manifest),
        etag: next_etag,
    })
}

/// Fetches the remote plugin marketplace catalog (`index.json`) with optional ETag caching.
pub fn fetch_plugin_registry(
    custom_url: Option<&str>,
    etag: Option<&str>,
) -> Result<RegistryFetchResult> {
    let url = custom_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PLUGIN_INDEX_URL);
    validate_https_url(url)?;

    let agent = build_agent(METADATA_TIMEOUT);
    let mut req = agent.get(url);
    if let Some(tag) = etag {
        req = req.header("If-None-Match", tag);
    }
    let mut resp = req
        .call()
        .with_context(|| format!("failed to fetch plugin registry from {url}"))?;
    let status = resp.status().as_u16();
    if status == 304 {
        return Ok(RegistryFetchResult::NotModified);
    }
    if !(200..300).contains(&status) {
        bail!("plugin registry returned HTTP {status}");
    }
    let next_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let mut raw = String::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_METADATA_BYTES)
        .read_to_string(&mut raw)?;
    let index: PluginRegistryIndex =
        serde_json::from_str(&raw).context("failed to parse plugin marketplace index.json")?;
    Ok(RegistryFetchResult::Updated {
        index,
        etag: next_etag,
    })
}

/// Scans `<plugins_dir>/*/manifest.toml` directly using `glimpse-core` with zero dependency on
/// `glimpse-plugin` / `zip` / `libloading` (keeping `glimpse-daemon` ultra-slim).
pub fn scan_installed_manifests(plugins_dir: &Path) -> Vec<PluginManifest> {
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("manifest.toml");
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        if let Ok(manifest) = PluginManifest::from_toml_str(&raw) {
            manifests.push(manifest);
        }
    }
    manifests.sort_by(|a, b| a.id.cmp(&b.id));
    manifests
}

/// Scans the default unified user plugins directory for installed plugin manifests.
pub fn scan_default_installed_manifests() -> Vec<PluginManifest> {
    scan_installed_manifests(&default_plugins_dir())
}

/// Compares locally installed plugin manifests against a remote [`PluginRegistryIndex`] and
/// returns all plugins that have a strictly newer version downloadable for the current host OS.
pub fn compute_plugin_updates(
    installed: &[PluginManifest],
    index: &PluginRegistryIndex,
    locale: Locale,
) -> Vec<PluginUpdateInfo> {
    let installed_map: HashMap<&str, &PluginManifest> =
        installed.iter().map(|m| (m.id.as_str(), m)).collect();

    let mut updates = Vec::new();
    for entry in &index.plugins {
        let Some(local) = installed_map.get(entry.id.as_str()) else {
            continue;
        };
        let Some(latest) = entry.latest_version.as_deref() else {
            continue;
        };
        if !compare_semver(latest, &local.version).is_gt() {
            continue;
        }
        let Some(asset) = entry.current_platform_asset() else {
            continue;
        };
        updates.push(PluginUpdateInfo {
            id: entry.id.clone(),
            name: entry.localized_name(locale).to_string(),
            current_version: local.version.clone(),
            latest_version: latest.to_string(),
            asset: asset.clone(),
        });
    }
    updates.sort_by(|a, b| a.id.cmp(&b.id));
    updates
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use glimpse_core::{RegistryPluginEntry, current_plugin_target_key};

    #[test]
    fn detects_plugin_updates_for_current_platform() {
        let manifest = PluginManifest::from_toml_str(
            r#"
id = "dev.glimpse.markdown"
name = "Markdown"
version = "0.2.1"
runtime = "native"
entry = "libglimpse_plugin_markdown.so"

[[capabilities]]
name = "preview.open"
extensions = ["md"]
"#,
        )
        .unwrap();
        let installed = vec![manifest];

        let mut targets = HashMap::new();
        targets.insert(
            current_plugin_target_key().to_string(),
            ReleaseAsset {
                url: "https://example.com/md.glimpseplugin".into(),
                size: 1024,
                sha256: Some("a".repeat(64)),
            },
        );
        let index = PluginRegistryIndex {
            schema_version: 1,
            generated_at: None,
            plugins: vec![RegistryPluginEntry {
                id: "dev.glimpse.markdown".into(),
                name: Some("Markdown Viewer".into()),
                name_i18n: HashMap::new(),
                description: None,
                description_i18n: HashMap::new(),
                category: Some("document".into()),
                extensions: vec!["md".into()],
                bundled: true,
                repo: "RainVice/glimpse-plugin".into(),
                homepage: "https://github.com/RainVice/glimpse-plugin".into(),
                latest_version: Some("1.0.0-alpha.1".into()),
                release_tag: Some("v1.0.0-alpha.1".into()),
                published_at: None,
                min_glimpse_version: None,
                targets,
            }],
        };

        let updates = compute_plugin_updates(&installed, &index, Locale::En);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].current_version, "0.2.1");
        assert_eq!(updates[0].latest_version, "1.0.0-alpha.1");
    }

    #[test]
    fn encodes_lowercase_sha256_hex() {
        // NIST FIPS 180-4 SHA-256 standard vector for "abc"
        let digest = Sha256::digest(b"abc");
        assert_eq!(
            encode_hex_lower(&digest),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
