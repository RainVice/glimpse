use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::Sender,
    },
};

use glimpse_core::{MarkdownBlock, configure_no_window};
use gpui_kit::*;

use crate::{
    ipc_queue::decode_via_worker_cached,
    state::GlimpseViewer,
    views::{markdown_view::LoadedInlineImage, sniff_image_format_and_dims},
};

/// Joins a relative Markdown/HTML image `src` against an archive entry path
/// (e.g. `docs/README.md` + `../img/a.png`).
fn resolve_archive_relative_path(entry_path: &str, src: &str) -> Option<String> {
    let clean_src = src.trim().split(['?', '#']).next()?.replace('\\', "/");
    if clean_src.is_empty()
        || clean_src.starts_with("http://")
        || clean_src.starts_with("https://")
        || clean_src.starts_with("data:")
    {
        return None;
    }
    let norm_entry = entry_path.replace('\\', "/");
    let mut parts: Vec<&str> = match norm_entry.rsplit_once('/') {
        Some((dir, _)) => dir.split('/').filter(|p| !p.is_empty()).collect(),
        None => Vec::new(),
    };
    for seg in clean_src.trim_start_matches('/').split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Fetches a remote image over HTTP/HTTPS on GPUI's background executor using the OS-native
/// `curl` binary, checking the shared generation counter before launching to drop stale fetches.
fn fetch_remote_image_cancellable(
    generation: u64,
    active_gen: &AtomicU64,
    url: String,
    tx: &Sender<(u64, String, Vec<u8>)>,
) {
    if active_gen.load(Ordering::Relaxed) != generation {
        return;
    }
    let mut cmd = Command::new(if cfg!(target_os = "windows") {
        "curl.exe"
    } else {
        "curl"
    });
    cmd.args([
        "-fsSL",
        "--max-time",
        "6",
        "--max-filesize",
        "8388608",
        &url,
    ]);
    configure_no_window(&mut cmd);

    if let Ok(out) = cmd.output()
        && out.status.success()
        && !out.stdout.is_empty()
        && out.stdout.len() <= 8 * 1024 * 1024
        && active_gen.load(Ordering::Relaxed) == generation
    {
        let _ = tx.send((generation, url, out.stdout));
    }
}

impl GlimpseViewer {
    /// Progressively loads Markdown/HTML inline images and pre-rendered Mermaid SVG diagrams:
    /// 0) Pre-rendered Mermaid SVG (`MarkdownBlock::CodeBlock { rendered_svg: Some(..) }`) -> immediate;
    /// 1) Local filesystem path -> immediate;
    /// 2) Archive-relative path -> async background extraction (never blocks GPUI UI thread);
    /// 3) Remote `http(s)://` URL -> async cancellable background fetch capped at 12 per document.
    pub fn load_inline_images(&mut self, blocks: &[MarkdownBlock], cx: &App) {
        let gen_id = self.remote_image_gen.load(Ordering::Relaxed);
        let mut remote_urls: Vec<String> = Vec::new();
        let mut archive_extractions: Vec<(PathBuf, String, String)> = Vec::new();
        let archive_ctx = self
            .current_path()
            .cloned()
            .zip(self.split.selected_archive_entry.clone());

        for (block_idx, block) in blocks.iter().enumerate() {
            if let MarkdownBlock::CodeBlock {
                rendered_svg: Some(svg),
                ..
            } = block
            {
                let bytes = svg.as_bytes().to_vec();
                let (fmt, w, h) =
                    sniff_image_format_and_dims(&bytes).unwrap_or((ImageFormat::Svg, 640, 360));
                self.surface.rich.inline_images.insert(
                    format!("mermaid://{block_idx}"),
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                continue;
            }

            let MarkdownBlock::Image {
                src, resolved_path, ..
            } = block
            else {
                continue;
            };

            let key = resolved_path.as_deref().unwrap_or(src.as_str()).to_string();
            if self.surface.rich.inline_images.contains_key(&key)
                || self.surface.rich.inline_images.contains_key(src)
            {
                continue;
            }

            // 1. Direct local file on disk
            if let Some(local_path) = resolved_path.as_deref()
                && let Ok(bytes) = fs::read(local_path)
                && bytes.len() <= 16 * 1024 * 1024
                && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
            {
                self.surface.rich.inline_images.insert(
                    local_path.to_string(),
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                continue;
            }

            // 2. Relative image inside an open archive (queued for async background extraction)
            if let Some((archive_path, entry_path)) = &archive_ctx
                && let Some(target_entry) = resolve_archive_relative_path(entry_path, src)
            {
                archive_extractions.push((archive_path.clone(), target_entry, src.clone()));
                continue;
            }

            // 3. Remote HTTP/HTTPS URL (queued for cancellable async fetch, capped at 12)
            if (src.starts_with("https://") || src.starts_with("http://")) && remote_urls.len() < 12
            {
                remote_urls.push(src.clone());
            }
        }

        // Dispatch archive inline image extractions off the UI thread.
        if !archive_extractions.is_empty() {
            let worker = self.worker.clone();
            let active_gen = self.remote_image_gen.clone();
            let tx = self.remote_img_tx.clone();
            self.surface.rich.pending_remote_images += archive_extractions.len();
            cx.background_executor()
                .spawn(async move {
                    for (archive_path, target_entry, src_key) in archive_extractions {
                        if active_gen.load(Ordering::Relaxed) != gen_id {
                            break;
                        }
                        if let Ok(tmp_img) =
                            worker.extract_archive_entry(&archive_path, &target_entry)
                        {
                            let loaded = fs::read(&tmp_img).ok();
                            let _ = fs::remove_file(&tmp_img);
                            if let Some(bytes) = loaded
                                && bytes.len() <= 16 * 1024 * 1024
                                && active_gen.load(Ordering::Relaxed) == gen_id
                            {
                                let _ = tx.send((gen_id, src_key, bytes));
                            }
                        }
                    }
                })
                .detach();
        }

        // Dispatch remote HTTP/HTTPS fetches on GPUI's background executor pool.
        for url in remote_urls {
            let active_gen = self.remote_image_gen.clone();
            let tx = self.remote_img_tx.clone();
            self.surface.rich.pending_remote_images += 1;
            cx.background_executor()
                .spawn(async move {
                    fetch_remote_image_cancellable(gen_id, &active_gen, url, &tx);
                })
                .detach();
        }
    }

    pub fn poll_remote_images(&mut self, cx: &mut Context<Self>) {
        let active_gen = self.remote_image_gen.load(Ordering::Relaxed);
        let mut updated = false;
        while let Ok((gen_id, src, bytes)) = self.remote_img_rx.try_recv() {
            if gen_id != active_gen {
                continue;
            }
            self.surface.rich.pending_remote_images =
                self.surface.rich.pending_remote_images.saturating_sub(1);
            if let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes) {
                self.surface.rich.inline_images.insert(
                    src,
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                updated = true;
            }
        }
        if updated {
            cx.notify();
        }
    }

    pub fn spawn_preloader(&self, cx: &App) {
        if self.paths.len() <= 1 {
            return;
        }
        let mut neighbors = Vec::with_capacity(2);
        if self.current_index + 1 < self.paths.len() {
            neighbors.push(self.paths[self.current_index + 1].clone());
        }
        if self.current_index > 0 {
            neighbors.push(self.paths[self.current_index - 1].clone());
        }
        self.preload_paths(neighbors, cx);
    }

    pub fn preload_paths(&self, neighbors: Vec<PathBuf>, cx: &App) {
        if neighbors.is_empty() {
            return;
        }
        let gen_id = self.preload_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let preload_gen = self.preload_generation.clone();
        let worker = self.preloader_worker.clone();
        let cache = self.cache.clone();

        cx.background_executor()
            .spawn(async move {
                for path in neighbors.into_iter().take(2) {
                    if preload_gen.load(Ordering::Relaxed) != gen_id {
                        break;
                    }
                    let _ = decode_via_worker_cached(&path, &worker, &cache, 2);
                }
            })
            .detach();
    }
}
