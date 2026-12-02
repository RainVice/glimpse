use std::fs;

use anyhow::Result;
use glimpse_core::{
    CancelToken, Decoder, DirectoryEntry, FileProbe, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes, priority,
};

const MAX_LISTED_ENTRIES: usize = 200;

pub struct FolderDecoder;

impl Decoder for FolderDecoder {
    fn id(&self) -> &'static str {
        "builtin.folder"
    }

    fn priority(&self) -> i32 {
        priority::FOLDER
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        probe.is_dir
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let mut entries = Vec::new();
        let mut file_count = 0u64;
        let mut dir_count = 0u64;
        let mut total_bytes = 0u64;
        let mut truncated = false;

        for entry in fs::read_dir(&probe.path)? {
            if cancel.is_cancelled() {
                anyhow::bail!("folder scan cancelled");
            }
            let entry = entry?;
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let size = if is_dir {
                0
            } else {
                meta.as_ref().map_or(0, |m| m.len())
            };

            if is_dir {
                dir_count += 1;
            } else {
                file_count += 1;
                total_bytes = total_bytes.saturating_add(size);
            }

            if entries.len() < MAX_LISTED_ENTRIES {
                entries.push(DirectoryEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir,
                    size,
                });
            } else {
                truncated = true;
            }
        }

        // Directories first, then alphabetical case-insensitive.
        entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });

        let subtitle = Some(format!(
            "{dir_count} folders · {file_count} files · {}",
            format_bytes(total_bytes)
        ));

        let properties = vec![
            PropertyItem::new("Type", "Folder"),
            PropertyItem::new("Folders", dir_count.to_string()),
            PropertyItem::new("Files", file_count.to_string()),
            PropertyItem::new("Direct Size", format_bytes(total_bytes)),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Folder {
                file_count,
                dir_count,
                total_bytes,
                entries,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}
