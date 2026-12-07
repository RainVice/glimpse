use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use glimpse_core::PluginManifest;

use crate::InstalledPlugin;

pub use glimpse_core::default_plugins_dir;

/// Retries directory removal/rename briefly so freshly terminated `glimpse-worker` processes on
/// Windows finish releasing native `.dll` handles before atomic replacement.
fn retry_fs_op<F>(mut op: F) -> io::Result<()>
where
    F: FnMut() -> io::Result<()>,
{
    let mut last_err = None;
    for attempt in 0..12 {
        match op() {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock
                ) || err.raw_os_error() == Some(32)
                    || err.raw_os_error() == Some(5);
                if !retryable || attempt == 11 {
                    return Err(err);
                }
                last_err = Some(err);
                thread::sleep(Duration::from_millis(80));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("filesystem retry exhausted")))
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
        retry_fs_op(|| fs::remove_dir_all(&target_dir))?;
    }
    retry_fs_op(|| fs::rename(&staging_dir, &target_dir))?;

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
        retry_fs_op(|| fs::remove_dir_all(&target_dir))?;
    }
    let _ = glimpse_core::PluginPrefsStore::remove_plugin_and_save(&safe_id);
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
permissions = ["read_target_file"]

[[capabilities]]
name = "preview.open"
extensions = ["sample"]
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
    fn rejects_zip_slip_traversal_entries() {
        assert!(safe_relative_path("../evil.dll").is_err());
        assert!(safe_relative_path("/etc/passwd").is_err());
        assert!(safe_relative_path("bin/plugin.wasm").is_ok());
    }
}
