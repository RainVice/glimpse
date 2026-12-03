use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

use thiserror::Error;

/// Maximum header bytes read once during file probing.
pub const PROBE_HEADER_LEN: usize = 8192;

#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("path does not exist: {0}")]
    NotFound(PathBuf),
    #[error("failed to inspect path {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Metadata + pre-read header captured once per preview request so decoders and
/// plugins do not repeatedly open the target file just to check eligibility.
#[derive(Debug, Clone)]
pub struct FileProbe {
    pub path: PathBuf,
    pub file_name: String,
    pub is_dir: bool,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
    pub extension: Option<String>,
    pub mime: Option<String>,
    pub header_bytes: Vec<u8>,
}

impl FileProbe {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ProbeError> {
        let path = path.as_ref().to_path_buf();
        let metadata = fs::metadata(&path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                ProbeError::NotFound(path.clone())
            } else {
                ProbeError::Io {
                    path: path.clone(),
                    source,
                }
            }
        })?;

        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        let is_dir = metadata.is_dir();
        let file_size = metadata.len();
        let modified = metadata.modified().ok();
        let extension = if is_dir {
            None
        } else {
            path.extension()
                .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        };

        let mut header_bytes = Vec::new();
        if !is_dir && file_size > 0 {
            let mut file = File::open(&path).map_err(|source| ProbeError::Io {
                path: path.clone(),
                source,
            })?;
            let to_read =
                usize::try_from(file_size.min(PROBE_HEADER_LEN as u64)).unwrap_or(PROBE_HEADER_LEN);
            header_bytes.resize(to_read, 0);
            let n = file
                .read(&mut header_bytes)
                .map_err(|source| ProbeError::Io {
                    path: path.clone(),
                    source,
                })?;
            header_bytes.truncate(n);
        }

        let mime = if is_dir {
            Some("inode/directory".to_string())
        } else {
            infer::get(&header_bytes).map(|kind| kind.mime_type().to_string())
        };

        Ok(Self {
            path,
            file_name,
            is_dir,
            file_size,
            modified,
            extension,
            mime,
            header_bytes,
        })
    }

    /// Returns true if the pre-read header looks like binary data (contains NUL
    /// bytes without a UTF-16 BOM or has a high control-character ratio).
    pub fn looks_binary(&self) -> bool {
        if self.header_bytes.is_empty() {
            return false;
        }
        // UTF-16 LE / BE BOMs legitimately contain NUL bytes.
        if self.header_bytes.starts_with(&[0xFF, 0xFE])
            || self.header_bytes.starts_with(&[0xFE, 0xFF])
        {
            return false;
        }
        if self.header_bytes.contains(&0x00) {
            return true;
        }
        let suspicious = self
            .header_bytes
            .iter()
            .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20 && b != 0x1B))
            .count();
        suspicious * 10 > self.header_bytes.len()
    }

    /// Discovers sorted sibling entries in the same parent directory so single-file
    /// preview sessions support `Left` / `Right` navigation and adjacent preloading.
    pub fn discover_siblings(&self) -> (Vec<PathBuf>, usize) {
        let Some(parent) = self.path.parent() else {
            return (vec![self.path.clone()], 0);
        };
        let Ok(read_dir) = fs::read_dir(parent) else {
            return (vec![self.path.clone()], 0);
        };

        let mut siblings: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .collect();
        siblings.sort_by_cached_key(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        });

        let target_name = self.path.file_name();
        let target_name_lower = target_name.map(|n| n.to_string_lossy().to_ascii_lowercase());
        let index = siblings
            .iter()
            .position(|p| {
                p == &self.path || (target_name.is_some() && p.file_name() == target_name)
            })
            .or_else(|| {
                let target_lower = target_name_lower.as_deref()?;
                siblings.iter().position(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase() == target_lower)
                })
            })
            .or_else(|| {
                let target_canonical = fs::canonicalize(&self.path).ok()?;
                siblings.iter().position(|p| {
                    fs::canonicalize(p)
                        .map(|c| c == target_canonical)
                        .unwrap_or(false)
                })
            })
            .unwrap_or(0);

        if siblings.is_empty() {
            (vec![self.path.clone()], 0)
        } else {
            (siblings, index)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn probes_text_file_and_detects_extension() {
        let dir = std::env::temp_dir().join(format!("glimpse-probe-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("Sample.RS");
        let mut f = File::create(&file_path).unwrap();
        writeln!(f, "fn main() {{ println!(\"hello\"); }}").unwrap();

        let probe = FileProbe::from_path(&file_path).unwrap();
        assert!(!probe.is_dir);
        assert_eq!(probe.extension.as_deref(), Some("rs"));
        assert!(!probe.looks_binary());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probes_binary_png_header() {
        let dir = std::env::temp_dir().join(format!("glimpse-probe-bin-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("pixel.png");
        // Minimal PNG signature + IHDR magic
        let png_sig: [u8; 16] = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R',
        ];
        fs::write(&file_path, png_sig).unwrap();

        let probe = FileProbe::from_path(&file_path).unwrap();
        assert_eq!(probe.mime.as_deref(), Some("image/png"));
        assert!(probe.looks_binary());

        let _ = fs::remove_dir_all(&dir);
    }
}
