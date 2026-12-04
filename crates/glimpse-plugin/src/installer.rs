use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use glimpse_core::PluginManifest;

use crate::InstalledPlugin;

pub use glimpse_core::default_plugins_dir;

const BUNDLED_STATE_FILE: &str = ".bundled-state.json";

/// Returns candidate read-only template directories shipping bundled official plugins
/// (e.g. macOS `Glimpse.app/Contents/Resources/bundled-plugins` or `<app>/bundled-plugins`).
///
/// Templates are NEVER silently shadow-loaded ahead of user deletions; instead
/// [`sync_bundled_plugins_into`] seeds them once into the unified user plugins directory
/// and records seeded plugin IDs in `.bundled-state.json` so user-deleted plugins stay
/// permanently uninstalled and user-updated plugins are never downgraded.
pub fn bundled_template_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        if let Some(parent) = exe_dir.parent() {
            // macOS `Glimpse.app/Contents/MacOS/glimpse-viewer` -> `Contents/Resources/bundled-plugins`
            let mac_res = parent.join("Resources").join("bundled-plugins");
            if mac_res.is_dir() {
                dirs.push(mac_res);
            }
            let parent_tpl = parent.join("bundled-plugins");
            if parent_tpl.is_dir() {
                dirs.push(parent_tpl);
            }
        }
        let sibling_tpl = exe_dir.join("bundled-plugins");
        if sibling_tpl.is_dir() {
            dirs.push(sibling_tpl);
        }
    }
    dirs
}

/// Backward-compatible alias returning bundled template directories.
pub fn bundled_plugins_dirs() -> Vec<PathBuf> {
    bundled_template_dirs()
}

/// Synchronizes bundled template plugins into the default unified plugins directory.
pub fn sync_bundled_plugins_default() -> Result<usize> {
    let templates = bundled_template_dirs();
    if templates.is_empty() {
        return Ok(0);
    }
    sync_bundled_plugins_into(&templates, &default_plugins_dir())
}

/// Seeds bundled plugin templates into `user_plugins_dir` using an anti-resurrection ledger
/// (`.bundled-state.json`):
/// 1. First run (plugin ID not in ledger): copies template into `<user_plugins_dir>/<id>` unless
///    already present, and records `id -> bundled_version`.
/// 2. User deleted `<user_plugins_dir>/<id>` after seeding: ledger still records `id`, so the
///    uninstalled plugin is NEVER resurrected on future launches.
/// 3. App upgrade ships a strictly newer `bundled_version` while `<user_plugins_dir>/<id>` is
///    still installed: atomically upgrades it ONLY if `bundled_version > installed_version`
///    (never downgrading a newer `.glimpseplugin` installed manually by the user).
pub fn sync_bundled_plugins_into(
    template_dirs: &[PathBuf],
    user_plugins_dir: &Path,
) -> Result<usize> {
    if template_dirs.is_empty() {
        return Ok(0);
    }
    fs::create_dir_all(user_plugins_dir)?;

    let state_path = user_plugins_dir.join(BUNDLED_STATE_FILE);
    let mut state: BTreeMap<String, String> = fs::read_to_string(&state_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let mut changed = false;
    let mut synced = 0usize;

    for tpl_root in template_dirs {
        let Ok(entries) = fs::read_dir(tpl_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let src_dir = entry.path();
            if !src_dir.is_dir() {
                continue;
            }
            let manifest_path = src_dir.join("manifest.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let Ok(raw_manifest) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = PluginManifest::from_toml_str(&raw_manifest) else {
                continue;
            };
            let Ok(safe_id) = sanitize_plugin_id(&manifest.id) else {
                continue;
            };

            let dest_dir = user_plugins_dir.join(&safe_id);
            let bundled_ver = manifest.version.clone();

            match state.get(&safe_id).cloned() {
                None => {
                    // Never seeded before: copy into user dir unless user already placed one there.
                    if !dest_dir.exists() {
                        copy_plugin_dir_atomic(&src_dir, &dest_dir, user_plugins_dir, &safe_id)?;
                        synced += 1;
                    }
                    state.insert(safe_id, bundled_ver);
                    changed = true;
                }
                Some(prev_seeded_ver) => {
                    // User intentionally deleted this built-in plugin -> respect uninstall forever!
                    if !dest_dir.exists() {
                        continue;
                    }
                    // Only upgrade when the app ships a strictly newer bundled version AND it is
                    // newer than whatever version the user currently has installed.
                    if compare_semver(&bundled_ver, &prev_seeded_ver).is_gt() {
                        let installed_ver = fs::read_to_string(dest_dir.join("manifest.toml"))
                            .ok()
                            .and_then(|s| PluginManifest::from_toml_str(&s).ok())
                            .map(|m| m.version);
                        let should_upgrade = installed_ver
                            .as_deref()
                            .is_none_or(|cur| compare_semver(&bundled_ver, cur).is_gt());
                        if should_upgrade {
                            copy_plugin_dir_atomic(
                                &src_dir,
                                &dest_dir,
                                user_plugins_dir,
                                &safe_id,
                            )?;
                            synced += 1;
                        }
                        state.insert(safe_id, bundled_ver);
                        changed = true;
                    }
                }
            }
        }
    }

    if changed {
        let serialized = serde_json::to_string_pretty(&state)?;
        let _ = fs::write(&state_path, serialized);
    }

    Ok(synced)
}

fn copy_plugin_dir_atomic(
    src_dir: &Path,
    dest_dir: &Path,
    plugins_root: &Path,
    safe_id: &str,
) -> Result<()> {
    let staging_dir = plugins_root.join(format!(".seed-{safe_id}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)?;

    if let Err(err) = copy_dir_recursive(src_dir, &staging_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    if dest_dir.exists() {
        fs::remove_dir_all(dest_dir)?;
    }
    fs::rename(&staging_dir, dest_dir)?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn parse_semver_tuple(ver: &str) -> (u64, u64, u64, String) {
    let trimmed = ver.trim().trim_start_matches('v');
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (trimmed, String::new()),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch, pre)
}

fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    let (amaj, amin, apat, apre) = parse_semver_tuple(a);
    let (bmaj, bmin, bpat, bpre) = parse_semver_tuple(b);
    (amaj, amin, apat).cmp(&(bmaj, bmin, bpat)).then_with(|| {
        match (apre.is_empty(), bpre.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater, // 1.0.0 > 1.0.0-alpha
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => apre.cmp(&bpre),
        }
    })
}

/// Inspects a `.glimpseplugin` ZIP package and validates its `manifest.toml`
/// without extracting any files to disk.
pub fn inspect_package(package_path: impl AsRef<Path>) -> Result<PluginManifest> {
    let file = File::open(package_path.as_ref()).with_context(|| {
        format!(
            "failed to open plugin package: {}",
            package_path.as_ref().display()
        )
    })?;
    let mut archive = zip::ZipArchive::new(file)?;
    let raw = {
        let mut manifest_entry = archive
            .by_name("manifest.toml")
            .context("plugin package is missing required `manifest.toml` at archive root")?;
        let mut buf = String::new();
        manifest_entry.read_to_string(&mut buf)?;
        buf
    };
    let manifest = PluginManifest::from_toml_str(&raw)?;

    // Verify the resolved platform entry (or at least one platform entry) exists inside the package.
    let resolved = manifest.resolved_entry();
    let has_resolved = !resolved.is_empty() && archive.by_name(resolved.as_ref()).is_ok();
    let has_any = manifest
        .declared_entries()
        .into_iter()
        .any(|e| archive.by_name(e).is_ok());

    if !has_resolved && !has_any {
        bail!(
            "declared plugin entry `{}` was not found inside package",
            resolved
        );
    }

    Ok(manifest)
}

/// Validates and safely extracts a `.glimpseplugin` archive into
/// `<plugins_dir>/<plugin_id>/`, guarding against zip-slip path traversal.
pub fn install_package(
    package_path: impl AsRef<Path>,
    plugins_dir: impl AsRef<Path>,
) -> Result<InstalledPlugin> {
    let manifest = inspect_package(package_path.as_ref())?;
    let safe_id = sanitize_plugin_id(&manifest.id)?;
    let target_dir = plugins_dir.as_ref().join(&safe_id);

    // Stage into a sibling temp directory first, then swap cleanly.
    let staging_dir = plugins_dir
        .as_ref()
        .join(format!(".staging-{safe_id}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)?;

    let extract_result = (|| -> Result<()> {
        let file = File::open(package_path.as_ref())?;
        let mut archive = zip::ZipArchive::new(file)?;

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let name = entry.name()?.into_owned();
            let rel_path = safe_relative_path(&name)?;
            let dest_path = staging_dir.join(&rel_path);

            if entry.is_dir() {
                fs::create_dir_all(&dest_path)?;
            } else {
                if let Some(parent) = dest_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&dest_path)?;
                io::copy(&mut entry, &mut out)?;
                #[cfg(unix)]
                if let Some(mode) = entry.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&dest_path, fs::Permissions::from_mode(mode));
                }
            }
        }
        Ok(())
    })();

    if let Err(err) = extract_result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    if target_dir.exists() {
        fs::remove_dir_all(&target_dir)?;
    }
    fs::rename(&staging_dir, &target_dir)?;

    Ok(InstalledPlugin {
        manifest,
        root_dir: target_dir,
        enabled: true,
    })
}

pub fn uninstall_plugin(plugin_id: &str, plugins_dir: impl AsRef<Path>) -> Result<()> {
    let safe_id = sanitize_plugin_id(plugin_id)?;
    let target_dir = plugins_dir.as_ref().join(&safe_id);
    if target_dir.exists() {
        fs::remove_dir_all(&target_dir)?;
    }
    Ok(())
}

fn sanitize_plugin_id(id: &str) -> Result<String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        bail!("unsafe plugin id: `{id}`");
    }
    Ok(trimmed.to_string())
}

fn safe_relative_path(raw: &str) -> Result<PathBuf> {
    let path = Path::new(raw);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("unsafe path entry inside plugin archive: `{raw}`");
            }
        }
    }
    if clean.as_os_str().is_empty() {
        bail!("empty path entry inside plugin archive");
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn inspects_and_installs_valid_glimpseplugin_package() {
        let base = std::env::temp_dir().join(format!("glimpse-pkg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let pkg_path = base.join("demo.glimpseplugin");

        {
            let file = File::create(&pkg_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("manifest.toml", opts).unwrap();
            zip.write_all(
                br#"
id = "dev.glimpse.sample"
name = "Sample Plugin"
version = "1.0.0"
runtime = "wasm"
entry = "plugin.wasm"
extensions = ["sample"]
permissions = ["read_target_file"]
"#,
            )
            .unwrap();
            zip.start_file("plugin.wasm", opts).unwrap();
            zip.write_all(b"\0asm\x01\0\0\0").unwrap();
            zip.finish().unwrap();
        }

        let inspected = inspect_package(&pkg_path).unwrap();
        assert_eq!(inspected.id, "dev.glimpse.sample");

        let install_root = base.join("installed");
        let installed = install_package(&pkg_path, &install_root).unwrap();
        assert!(installed.entry_path().is_file());

        uninstall_plugin("dev.glimpse.sample", &install_root).unwrap();
        assert!(!installed.root_dir.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bundled_seeding_respects_uninstall_and_never_downgrades_user_updates() {
        let base = std::env::temp_dir().join(format!("glimpse-seed-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let tpl_dir = base.join("bundled-plugins");
        let user_dir = base.join("user-plugins");

        let write_plugin = |root: &Path, id: &str, ver: &str, payload: &str| {
            let dir = root.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("manifest.toml"),
                format!(
                    r#"
id = "{id}"
name = "{id}"
version = "{ver}"
runtime = "wasm"
entry = "p.wasm"
extensions = ["demo"]
"#
                ),
            )
            .unwrap();
            fs::write(dir.join("p.wasm"), payload).unwrap();
        };

        write_plugin(&tpl_dir, "dev.glimpse.a", "0.1.0", "bundled-a-v1");
        write_plugin(&tpl_dir, "dev.glimpse.b", "0.1.0", "bundled-b-v1");

        // 1. First launch seeds both built-in plugins into user_dir
        assert_eq!(
            sync_bundled_plugins_into(std::slice::from_ref(&tpl_dir), &user_dir).unwrap(),
            2
        );
        assert!(user_dir.join("dev.glimpse.a/p.wasm").is_file());
        assert!(user_dir.join("dev.glimpse.b/p.wasm").is_file());

        // 2. User deletes dev.glimpse.a (uninstall) and manually upgrades dev.glimpse.b to 0.3.0
        uninstall_plugin("dev.glimpse.a", &user_dir).unwrap();
        write_plugin(&user_dir, "dev.glimpse.b", "0.3.0", "user-b-v3");

        // 3. App ships newer bundled 0.2.0 for both plugins
        write_plugin(&tpl_dir, "dev.glimpse.a", "0.2.0", "bundled-a-v2");
        write_plugin(&tpl_dir, "dev.glimpse.b", "0.2.0", "bundled-b-v2");

        assert_eq!(
            sync_bundled_plugins_into(std::slice::from_ref(&tpl_dir), &user_dir).unwrap(),
            0
        );
        // Uninstalled plugin MUST NOT be resurrected!
        assert!(!user_dir.join("dev.glimpse.a").exists());
        // Newer user-installed plugin (0.3.0) MUST NOT be downgraded to 0.2.0!
        assert_eq!(
            fs::read_to_string(user_dir.join("dev.glimpse.b/p.wasm")).unwrap(),
            "user-b-v3"
        );

        // 4. App ships 0.4.0 for dev.glimpse.b (> 0.3.0) -> cleanly upgrades in place!
        write_plugin(&tpl_dir, "dev.glimpse.b", "0.4.0", "bundled-b-v4");
        assert_eq!(
            sync_bundled_plugins_into(std::slice::from_ref(&tpl_dir), &user_dir).unwrap(),
            1
        );
        assert_eq!(
            fs::read_to_string(user_dir.join("dev.glimpse.b/p.wasm")).unwrap(),
            "bundled-b-v4"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_zip_slip_traversal_entries() {
        assert!(safe_relative_path("../evil.dll").is_err());
        assert!(safe_relative_path("/etc/passwd").is_err());
        assert!(safe_relative_path("bin/plugin.wasm").is_ok());
    }
}
