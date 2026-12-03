use std::{
    fs::File,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use bzip2_rs::DecoderReader as Bz2Decoder;
use flate2::read::GzDecoder;
use glimpse_core::{
    ArchiveEntry, CancelToken, Decoder, FileProbe, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes,
};
use ruzstd::decoding::StreamingDecoder as ZstdDecoder;
use sevenz_rust2::{ArchiveReader as SevenZReader, Password};

const MAX_ARCHIVE_ENTRIES: usize = 500;
const MAX_NESTED_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STREAM_SCAN_BYTES: u64 = 64 * 1024 * 1024;

pub struct ArchiveDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SingleGz,
    SingleBz2,
    SingleXz,
    SingleZst,
    Rar,
}

impl ArchiveDecoder {
    fn detect(probe: &FileProbe) -> Option<ArchiveKind> {
        let lower_name = probe.file_name.to_ascii_lowercase();
        if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
            return Some(ArchiveKind::TarGz);
        }
        if lower_name.ends_with(".tar.bz2")
            || lower_name.ends_with(".tbz2")
            || lower_name.ends_with(".tbz")
        {
            return Some(ArchiveKind::TarBz2);
        }
        if lower_name.ends_with(".tar.xz") || lower_name.ends_with(".txz") {
            return Some(ArchiveKind::TarXz);
        }
        if lower_name.ends_with(".tar.zst") || lower_name.ends_with(".tzst") {
            return Some(ArchiveKind::TarZst);
        }

        if let Some(mime) = probe.mime.as_deref() {
            match mime {
                "application/zip" => return Some(ArchiveKind::Zip),
                "application/x-7z-compressed" => return Some(ArchiveKind::SevenZ),
                "application/x-tar" => return Some(ArchiveKind::Tar),
                "application/vnd.rar" | "application/x-rar-compressed" => {
                    return Some(ArchiveKind::Rar);
                }
                _ => {}
            }
        }

        match probe.extension.as_deref()? {
            "zip" | "jar" | "whl" | "epub" | "apk" | "ipa" | "nupkg" | "glimpseplugin"
            | "qlplugin" => Some(ArchiveKind::Zip),
            "7z" => Some(ArchiveKind::SevenZ),
            "tar" => Some(ArchiveKind::Tar),
            "gz" => Some(ArchiveKind::SingleGz),
            "bz2" => Some(ArchiveKind::SingleBz2),
            "xz" => Some(ArchiveKind::SingleXz),
            "zst" | "zstd" => Some(ArchiveKind::SingleZst),
            "rar" => Some(ArchiveKind::Rar),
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
                ArchiveKind::SevenZ => read_7z(probe, cancel)?,
                ArchiveKind::Tar => read_tar(File::open(&probe.path)?, "TAR", cancel)?,
                ArchiveKind::TarGz => {
                    read_tar(GzDecoder::new(File::open(&probe.path)?), "TAR.GZ", cancel)?
                }
                ArchiveKind::TarBz2 => {
                    read_tar(Bz2Decoder::new(File::open(&probe.path)?), "TAR.BZ2", cancel)?
                }
                ArchiveKind::TarXz => {
                    let raw = decompress_xz_bounded(&probe.path, MAX_STREAM_SCAN_BYTES)?;
                    read_tar(Cursor::new(raw), "TAR.XZ", cancel)?
                }
                ArchiveKind::TarZst => {
                    let dec = ZstdDecoder::new(File::open(&probe.path)?)
                        .map_err(|e| anyhow::anyhow!("zstd header error: {e}"))?;
                    read_tar(dec, "TAR.ZST", cancel)?
                }
                ArchiveKind::SingleGz => read_single_compressed(probe, "GZIP", ".gz"),
                ArchiveKind::SingleBz2 => read_single_compressed(probe, "BZIP2", ".bz2"),
                ArchiveKind::SingleXz => read_single_compressed(probe, "XZ", ".xz"),
                ArchiveKind::SingleZst => read_single_compressed(probe, "ZSTD", ".zst"),
                ArchiveKind::Rar => read_rar(probe, cancel)?,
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

fn sort_archive_entries(entries: &mut [ArchiveEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.path
                .to_ascii_lowercase()
                .cmp(&b.path.to_ascii_lowercase())
        })
    });
}

fn read_single_compressed(probe: &FileProbe, label: &str, suffix: &str) -> ArchiveScanResult {
    let inner_name = probe
        .file_name
        .strip_suffix(suffix)
        .or_else(|| {
            let lower = probe.file_name.to_ascii_lowercase();
            lower
                .strip_suffix(suffix)
                .map(|s| &probe.file_name[..s.len()])
        })
        .filter(|s| !s.is_empty())
        .unwrap_or("payload.bin")
        .to_string();

    let entries = vec![ArchiveEntry {
        path: inner_name,
        is_dir: false,
        uncompressed_size: probe.file_size,
        compressed_size: probe.file_size,
    }];
    (
        label.to_string(),
        entries,
        1,
        probe.file_size,
        probe.file_size,
        false,
    )
}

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

    sort_archive_entries(&mut entries);
    Ok((
        "ZIP".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn read_7z(probe: &FileProbe, cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let reader = SevenZReader::open(&probe.path, Password::empty())
        .map_err(|err| anyhow::anyhow!("failed to open 7z archive: {err}"))?;
    let files = &reader.archive().files;
    let total_entries = files.len();
    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    let mut total_uncompressed = 0u64;

    for item in files {
        if cancel.is_cancelled() {
            bail!("7z scan cancelled");
        }
        let size = item.size;
        total_uncompressed = total_uncompressed.saturating_add(size);
        if entries.len() < MAX_ARCHIVE_ENTRIES {
            entries.push(ArchiveEntry {
                path: item.name.clone(),
                is_dir: item.is_directory,
                uncompressed_size: size,
                compressed_size: 0,
            });
        }
    }

    sort_archive_entries(&mut entries);
    Ok((
        "7Z".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        probe.file_size,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn read_tar<R: Read>(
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

    sort_archive_entries(&mut entries);
    Ok((
        format_label.to_string(),
        entries,
        total_entries,
        total_uncompressed,
        0,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

/// Pure-Rust RAR4 & RAR5 header scanner reading file/directory entries directly
/// without requiring proprietary C++ UnRAR libraries.
fn read_rar(probe: &FileProbe, cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let data = std::fs::read(&probe.path)?;
    if data.starts_with(b"Rar!\x1A\x07\x01\x00") {
        parse_rar5_entries(&data, cancel)
    } else if data.starts_with(b"Rar!\x1A\x07\x00") {
        parse_rar4_entries(&data, cancel)
    } else {
        bail!("invalid RAR signature");
    }
}

fn read_vint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *data.get(*pos)?;
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn parse_rar5_entries(data: &[u8], cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let mut pos = 8usize;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;

    while pos + 7 <= data.len() {
        if cancel.is_cancelled() {
            bail!("rar5 scan cancelled");
        }
        pos += 4; // header CRC32
        let Some(hdr_size) = read_vint(data, &mut pos) else {
            break;
        };
        let hdr_start = pos;
        let Some(hdr_end) = hdr_start.checked_add(hdr_size as usize) else {
            break;
        };
        if hdr_end > data.len() {
            break;
        }

        let Some(hdr_type) = read_vint(data, &mut pos) else {
            break;
        };
        let Some(hdr_flags) = read_vint(data, &mut pos) else {
            break;
        };
        let _extra_size = if (hdr_flags & 0x01) != 0 {
            read_vint(data, &mut pos).unwrap_or(0)
        } else {
            0
        };
        let data_size = if (hdr_flags & 0x02) != 0 {
            read_vint(data, &mut pos).unwrap_or(0)
        } else {
            0
        };

        // Header type 2 = File header
        if hdr_type == 2 {
            let file_flags = read_vint(data, &mut pos).unwrap_or(0);
            let unp_size = read_vint(data, &mut pos).unwrap_or(0);
            let _attrs = read_vint(data, &mut pos);
            if (file_flags & 0x02) != 0 {
                pos = pos.saturating_add(4); // mtime
            }
            if (file_flags & 0x04) != 0 {
                pos = pos.saturating_add(4); // data CRC32
            }
            let _comp_info = read_vint(data, &mut pos);
            let _host_os = read_vint(data, &mut pos);
            if let Some(name_len) = read_vint(data, &mut pos) {
                let name_len = name_len as usize;
                if pos + name_len <= hdr_end {
                    let name = String::from_utf8_lossy(&data[pos..pos + name_len]).into_owned();
                    let is_dir = (file_flags & 0x01) != 0;
                    total_entries += 1;
                    total_uncompressed = total_uncompressed.saturating_add(unp_size);
                    total_compressed = total_compressed.saturating_add(data_size);
                    if entries.len() < MAX_ARCHIVE_ENTRIES {
                        entries.push(ArchiveEntry {
                            path: name,
                            is_dir,
                            uncompressed_size: unp_size,
                            compressed_size: data_size,
                        });
                    }
                }
            }
        } else if hdr_type == 5 {
            // End of archive
            break;
        }

        pos = hdr_end.saturating_add(data_size as usize);
    }

    sort_archive_entries(&mut entries);
    Ok((
        "RAR5".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn parse_rar4_entries(data: &[u8], cancel: &CancelToken) -> Result<ArchiveScanResult> {
    let mut pos = 7usize;
    let mut entries = Vec::new();
    let mut total_entries = 0usize;
    let mut total_uncompressed = 0u64;
    let mut total_compressed = 0u64;

    while pos + 7 <= data.len() {
        if cancel.is_cancelled() {
            bail!("rar4 scan cancelled");
        }
        let head_type = data[pos + 2];
        let head_flags = u16::from_le_bytes([data[pos + 3], data[pos + 4]]);
        let head_size = u16::from_le_bytes([data[pos + 5], data[pos + 6]]) as usize;
        if head_size < 7 || pos + head_size > data.len() {
            break;
        }

        let add_size = if head_type == 0x74 || (head_flags & 0x8000) != 0 {
            if pos + 11 <= data.len() {
                u32::from_le_bytes([data[pos + 7], data[pos + 8], data[pos + 9], data[pos + 10]])
                    as u64
            } else {
                0
            }
        } else {
            0
        };

        // 0x74 = File header
        if head_type == 0x74 && pos + 32 <= data.len() {
            let unp_size = u32::from_le_bytes([
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
            ]) as u64;
            let name_size = u16::from_le_bytes([data[pos + 26], data[pos + 27]]) as usize;
            let mut name_off = pos + 32;
            if (head_flags & 0x0100) != 0 {
                name_off += 8; // 64-bit sizes
            }
            if name_off + name_size <= pos + head_size {
                let raw_name = &data[name_off..name_off + name_size];
                let name = String::from_utf8_lossy(raw_name)
                    .split('\0')
                    .next()
                    .unwrap_or("")
                    .replace('\\', "/");
                let is_dir = (head_flags & 0x00E0) == 0x00E0;
                if !name.is_empty() {
                    total_entries += 1;
                    total_uncompressed = total_uncompressed.saturating_add(unp_size);
                    total_compressed = total_compressed.saturating_add(add_size);
                    if entries.len() < MAX_ARCHIVE_ENTRIES {
                        entries.push(ArchiveEntry {
                            path: name,
                            is_dir,
                            uncompressed_size: unp_size,
                            compressed_size: add_size,
                        });
                    }
                }
            }
        } else if head_type == 0x7B {
            break;
        }

        pos = pos
            .saturating_add(head_size)
            .saturating_add(add_size as usize);
    }

    sort_archive_entries(&mut entries);
    Ok((
        "RAR".to_string(),
        entries,
        total_entries,
        total_uncompressed,
        total_compressed,
        total_entries > MAX_ARCHIVE_ENTRIES,
    ))
}

fn decompress_xz_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut out = Vec::new();
    lzma_rs::xz_decompress(&mut reader, &mut out)
        .map_err(|e| anyhow::anyhow!("xz decompression failed: {e}"))?;
    if out.len() as u64 > limit {
        out.truncate(limit as usize);
    }
    Ok(out)
}

/// Safely extracts a single file entry from any supported archive (`.zip`, `.7z`, `.tar`,
/// `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`, `.gz`, `.bz2`, `.xz`, `.zst`, or `.rar`
/// via external `7z`/`unrar` if installed) into a bounded temp file for secondary preview.
pub fn extract_archive_entry_to_temp(archive_path: &Path, entry_path: &str) -> Result<PathBuf> {
    let probe = FileProbe::from_path(archive_path)?;
    let kind = ArchiveDecoder::detect(&probe)
        .ok_or_else(|| anyhow::anyhow!("not a supported archive: {}", archive_path.display()))?;

    let leaf_name = Path::new(entry_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains(".."))
        .unwrap_or("entry.bin");
    let safe_leaf: String = leaf_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();

    let out_dir = std::env::temp_dir().join("glimpse-nested");
    std::fs::create_dir_all(&out_dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dest = out_dir.join(format!("{}-{stamp}-{safe_leaf}", std::process::id()));

    match kind {
        ArchiveKind::Zip => {
            let file = File::open(archive_path)?;
            let mut archive = zip::ZipArchive::new(file)?;
            let item = archive.by_name(entry_path)?;
            if item.is_dir() {
                bail!("cannot preview directory entry");
            }
            if item.size() > MAX_NESTED_PREVIEW_BYTES {
                bail!(
                    "entry exceeds {} secondary-preview limit",
                    format_bytes(MAX_NESTED_PREVIEW_BYTES)
                );
            }
            copy_bounded(item, &dest)?;
        }
        ArchiveKind::SevenZ => {
            let mut reader = SevenZReader::open(archive_path, Password::empty())
                .map_err(|e| anyhow::anyhow!("7z open failed: {e}"))?;
            let meta = reader
                .archive()
                .files
                .iter()
                .find(|f| f.name == entry_path)
                .context("entry not found in 7z archive")?;
            if meta.is_directory {
                bail!("cannot preview directory entry");
            }
            if meta.size > MAX_NESTED_PREVIEW_BYTES {
                bail!(
                    "entry exceeds {} secondary-preview limit",
                    format_bytes(MAX_NESTED_PREVIEW_BYTES)
                );
            }
            let bytes = reader
                .read_file(entry_path)
                .map_err(|e| anyhow::anyhow!("7z extract failed: {e}"))?;
            std::fs::write(&dest, bytes)?;
        }
        ArchiveKind::Tar => {
            extract_tar_entry(File::open(archive_path)?, entry_path, &dest)?;
        }
        ArchiveKind::TarGz => {
            extract_tar_entry(GzDecoder::new(File::open(archive_path)?), entry_path, &dest)?;
        }
        ArchiveKind::TarBz2 => {
            extract_tar_entry(
                Bz2Decoder::new(File::open(archive_path)?),
                entry_path,
                &dest,
            )?;
        }
        ArchiveKind::TarXz => {
            let raw = decompress_xz_bounded(archive_path, MAX_STREAM_SCAN_BYTES)?;
            extract_tar_entry(Cursor::new(raw), entry_path, &dest)?;
        }
        ArchiveKind::TarZst => {
            let dec = ZstdDecoder::new(File::open(archive_path)?)
                .map_err(|e| anyhow::anyhow!("zstd decode error: {e}"))?;
            extract_tar_entry(dec, entry_path, &dest)?;
        }
        ArchiveKind::SingleGz => {
            copy_bounded(GzDecoder::new(File::open(archive_path)?), &dest)?;
        }
        ArchiveKind::SingleBz2 => {
            copy_bounded(Bz2Decoder::new(File::open(archive_path)?), &dest)?;
        }
        ArchiveKind::SingleXz => {
            let raw = decompress_xz_bounded(archive_path, MAX_NESTED_PREVIEW_BYTES)?;
            std::fs::write(&dest, raw)?;
        }
        ArchiveKind::SingleZst => {
            let dec = ZstdDecoder::new(File::open(archive_path)?)
                .map_err(|e| anyhow::anyhow!("zstd decode error: {e}"))?;
            copy_bounded(dec, &dest)?;
        }
        ArchiveKind::Rar => {
            extract_rar_via_system_tool(archive_path, entry_path, &dest)?;
        }
    }

    Ok(dest)
}

fn copy_bounded<R: Read>(reader: R, dest: &Path) -> Result<()> {
    let mut out = File::create(dest)?;
    let mut limited = reader.take(MAX_NESTED_PREVIEW_BYTES + 1);
    let copied = std::io::copy(&mut limited, &mut out)?;
    if copied > MAX_NESTED_PREVIEW_BYTES {
        let _ = std::fs::remove_file(dest);
        bail!(
            "entry exceeds {} secondary-preview limit",
            format_bytes(MAX_NESTED_PREVIEW_BYTES)
        );
    }
    Ok(())
}

fn extract_tar_entry<R: Read>(reader: R, entry_path: &str, dest: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries()? {
        let entry = entry?;
        let current = entry.path()?.to_string_lossy().into_owned();
        if current == entry_path {
            if entry.header().entry_type().is_dir() {
                bail!("cannot preview directory entry");
            }
            return copy_bounded(entry, dest);
        }
    }
    bail!("entry `{entry_path}` not found in tar archive")
}

fn extract_rar_via_system_tool(archive_path: &Path, entry_path: &str, dest: &Path) -> Result<()> {
    // Try system `7z` or `unrar` if installed on the user's machine.
    let candidates: &[(&str, Vec<&str>)] =
        &[("7z", vec!["e", "-so"]), ("unrar", vec!["p", "-inul"])];
    for (bin, args) in candidates {
        let mut cmd = Command::new(bin);
        cmd.args(args).arg(archive_path).arg(entry_path);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(output) = cmd.output()
            && output.status.success()
            && !output.stdout.is_empty()
            && output.stdout.len() as u64 <= MAX_NESTED_PREVIEW_BYTES
        {
            std::fs::write(dest, &output.stdout)?;
            return Ok(());
        }
    }
    bail!(
        "RAR directory listing is built-in; extracting `{entry_path}` requires 7z or unrar in PATH"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn lists_zip_central_directory_without_extracting() {
        let dir = std::env::temp_dir().join(format!("glimpse-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("sample.zip");

        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            writer.start_file("src/main.rs", opts).unwrap();
            writer
                .write_all(b"fn main() { println!(\"hi\"); }\n")
                .unwrap();
            writer.finish().unwrap();
        }

        let probe = FileProbe::from_path(&zip_path).unwrap();
        let decoder = ArchiveDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                ..
            } => {
                assert_eq!(format, "ZIP");
                assert_eq!(total_entries, 1);
                assert_eq!(entries[0].path, "src/main.rs");
            }
            other => panic!("expected Archive body, got {other:?}"),
        }

        let extracted = extract_archive_entry_to_temp(&zip_path, "src/main.rs").unwrap();
        assert_eq!(
            std::fs::read_to_string(&extracted).unwrap(),
            "fn main() { println!(\"hi\"); }\n"
        );
        let _ = std::fs::remove_file(&extracted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_and_extracts_tar_xz_archive() {
        let dir = std::env::temp_dir().join(format!("glimpse-txz-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let txz_path = dir.join("demo.tar.xz");

        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let data = b"hello from tar.xz!\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "docs/readme.txt", &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let mut xz_bytes = Vec::new();
        lzma_rs::xz_compress(&mut Cursor::new(&tar_bytes), &mut xz_bytes).unwrap();
        std::fs::write(&txz_path, xz_bytes).unwrap();

        let probe = FileProbe::from_path(&txz_path).unwrap();
        let doc = ArchiveDecoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Archive {
                format, entries, ..
            } => {
                assert_eq!(format, "TAR.XZ");
                assert_eq!(entries[0].path, "docs/readme.txt");
            }
            other => panic!("expected Archive body, got {other:?}"),
        }

        let extracted = extract_archive_entry_to_temp(&txz_path, "docs/readme.txt").unwrap();
        assert_eq!(
            std::fs::read_to_string(&extracted).unwrap(),
            "hello from tar.xz!\n"
        );
        let _ = std::fs::remove_file(&extracted);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
