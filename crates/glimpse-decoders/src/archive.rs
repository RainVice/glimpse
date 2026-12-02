use std::fs::File;

use anyhow::{Result, bail};
use flate2::read::GzDecoder;
use glimpse_core::{
    ArchiveEntry, CancelToken, Decoder, FileProbe, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes,
};

const MAX_ARCHIVE_ENTRIES: usize = 500;

pub struct ArchiveDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    Tar,
    TarGz,
}

impl ArchiveDecoder {
    fn detect(probe: &FileProbe) -> Option<ArchiveKind> {
        let lower_name = probe.file_name.to_ascii_lowercase();
        if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
            return Some(ArchiveKind::TarGz);
        }
        if probe.mime.as_deref() == Some("application/zip") {
            return Some(ArchiveKind::Zip);
        }
        if probe.mime.as_deref() == Some("application/x-tar") {
            return Some(ArchiveKind::Tar);
        }
        match probe.extension.as_deref()? {
            "zip" | "jar" | "whl" | "epub" | "apk" | "glimpseplugin" | "qlplugin" => {
                Some(ArchiveKind::Zip)
            }
            "tar" => Some(ArchiveKind::Tar),
            _ => None,
        }
    }
}

impl Decoder for ArchiveDecoder {
    fn id(&self) -> &'static str {
        "builtin.archive"
    }

    fn priority(&self) -> i32 {
        50
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && Self::detect(probe).is_some()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let kind =
            Self::detect(probe).ok_or_else(|| anyhow::anyhow!("unsupported archive format"))?;

        let (format_label, entries, total_entries, total_uncompressed, total_compressed, truncated) =
            match kind {
                ArchiveKind::Zip => read_zip(probe, cancel)?,
                ArchiveKind::Tar => read_tar(File::open(&probe.path)?, "TAR", cancel)?,
                ArchiveKind::TarGz => {
                    read_tar(GzDecoder::new(File::open(&probe.path)?), "TAR.GZ", cancel)?
                }
            };

        let ratio = if total_uncompressed > 0 && total_compressed > 0 {
            let pct = (total_compressed as f64 / total_uncompressed as f64) * 100.0;
            format!("{pct:.1}%")
        } else {
            "—".to_string()
        };

        let subtitle = Some(format!(
            "{format_label} · {total_entries} items · {} (uncompressed {})",
            format_bytes(probe.file_size),
            format_bytes(total_uncompressed)
        ));

        let properties = vec![
            PropertyItem::new("Format", format_label.clone()),
            PropertyItem::new("Entries", total_entries.to_string()),
            PropertyItem::new("Archive Size", format_bytes(probe.file_size)),
            PropertyItem::new("Uncompressed", format_bytes(total_uncompressed)),
            PropertyItem::new("Compressed Ratio", ratio),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Archive {
                format: format_label,
                entries,
                total_entries,
                total_uncompressed,
                total_compressed,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

type ArchiveScanResult = (String, Vec<ArchiveEntry>, usize, u64, u64, bool);

fn read_zip(probe: &FileProbe, cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let file = File::open(&probe.path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let total_entries = archive.len();
    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;

    for i in 0..total_entries {
        if cancel.is_cancelled() {
            bail!("zip scan cancelled");
        }
        let item = archive.by_index_raw(i)?;
        let is_dir = item.is_dir();
        let uncompressed = item.size();
        let compressed = item.compressed_size();
        total_uncompressed = total_uncompressed.saturating_add(uncompressed);
        total_compressed = total_compressed.saturating_add(compressed);

        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path: item.name()?.into_owned(),
                is_dir,
                uncompressed_size: uncompressed,
                compressed_size: compressed,
            });
        }
    }

    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.path
                .to_ascii_lowercase()
                .cmp(&b.path.to_ascii_lowercase())
        })
    });

    Ok((
        "ZIP".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn read_tar<R: std::io::Read>(
    reader: R,
    format_label: &str,
    cancel: &CancelToken,
) -> Result<ArchiveScanResult> {
    let mut archive = tar::Archive::new(reader);
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;

    for entry in archive.entries()? {
        if cancel.is_cancelled() {
            bail!("tar scan cancelled");
        }
        let entry = entry?;
        let header = entry.header();
        let is_dir = header.entry_type().is_dir();
        let size = header.size().unwrap_or(0);
        let path = entry.path()?.to_string_lossy().into_owned();
        total_entries += 1;
        total_uncompressed = total_uncompressed.saturating_add(size);

        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path,
                is_dir,
                uncompressed_size: size,
                compressed_size: 0,
            });
        }
    }

    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.path
                .to_ascii_lowercase()
                .cmp(&b.path.to_ascii_lowercase())
        })
    });

    Ok((
        format_label.to_string(),
        entries,
        total_entries,
        total_uncompressed,
        0,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn lists_zip_central_directory_without_extracting() {
        let dir = std::env::temp_dir().join(format!("glimpse-zip-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.zip");

        {
            let file = File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.add_directory("docs/", opts).unwrap();
            zip.start_file("docs/hello.txt", opts).unwrap();
            zip.write_all(b"hello archive").unwrap();
            zip.finish().unwrap();
        }

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = ArchiveDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Archive {
                total_entries,
                entries,
                ..
            } => {
                assert_eq!(total_entries, 2);
                assert!(entries[0].is_dir);
                assert_eq!(entries[1].path, "docs/hello.txt");
            }
            other => panic!("expected Archive body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
