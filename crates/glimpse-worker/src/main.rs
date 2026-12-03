#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

use anyhow::Result;
use glimpse_core::{CancelToken, DecoderRegistry, FileProbe, PreviewBody, PreviewDocument};
use glimpse_decoders::core_registry;
use glimpse_highlight::enrich_document_highlights;
use glimpse_ipc::{WorkerRequest, WorkerResponse, read_worker_request, write_worker_response};
use glimpse_plugin::{PluginHost, PluginRegistry, bundled_plugins_dirs, default_plugins_dir};
use tracing::{debug, info, warn};

const DEFAULT_IDLE_SECS: u64 = 15;

fn parse_idle_secs() -> u64 {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--idle-secs"
            && let Some(val) = args.next()
            && let Ok(secs) = val.parse::<u64>()
        {
            return secs.max(1);
        }
    }
    DEFAULT_IDLE_SECS
}

fn load_plugin_registry() -> PluginRegistry {
    let mut reg = PluginRegistry::new();
    for dir in bundled_plugins_dirs() {
        match reg.scan_dir(&dir) {
            Ok(count) if count > 0 => {
                debug!(count, dir = %dir.display(), "worker loaded bundled plugin manifests");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, dir = %dir.display(), "worker failed to scan bundled plugins");
            }
        }
    }

    let user_dir = default_plugins_dir();
    match reg.scan_dir(&user_dir) {
        Ok(count) if count > 0 => {
            debug!(count, dir = %user_dir.display(), "worker loaded user plugin manifests");
        }
        Ok(_) => {}
        Err(err) => {
            warn!(error = %err, dir = %user_dir.display(), "worker failed to scan user plugins");
        }
    }
    reg
}

fn decode_once(
    path: &Path,
    registry: &DecoderRegistry,
    plugins: &PluginRegistry,
    host: &PluginHost,
) -> Result<PreviewDocument> {
    let probe = FileProbe::from_path(path)?;
    let cancel = CancelToken::new();
    let core_prio = registry
        .match_decoder(&probe)
        .map(|d| d.priority())
        .unwrap_or(i32::MIN);

    let mut doc = if let Some(plugin_doc) =
        plugins.try_render_format(host, &probe, core_prio.saturating_add(1), &cancel)
    {
        plugin_doc
    } else {
        registry.decode(&probe, &cancel)?
    };

    enrich_document_highlights(&mut doc, &probe, &cancel);

    let extra_props = plugins.collect_inspector_properties(host, &probe, &cancel);
    if !extra_props.is_empty() {
        doc.properties.extend(extra_props);
    }

    Ok(doc)
}

fn decode_with_redirects(
    path: &Path,
    registry: &DecoderRegistry,
    plugins: &PluginRegistry,
    host: &PluginHost,
    max_redirects: u8,
) -> Result<PreviewDocument> {
    let mut current_path = path.to_path_buf();
    for _ in 0..=max_redirects {
        let doc = decode_once(&current_path, registry, plugins, host)?;
        if let PreviewBody::Redirect { target_path, .. } = &doc.body {
            let next = PathBuf::from(target_path);
            if next.exists() && next != current_path {
                current_path = next;
                continue;
            }
        }
        return Ok(doc);
    }
    decode_once(&current_path, registry, plugins, host)
}

fn main() {
    // Always write logs to stderr; stdout carries binary-framed WorkerResponse packets exclusively.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_worker=warn".into()),
        )
        .init();

    let idle_secs = parse_idle_secs();
    let idle_timeout = Duration::from_secs(idle_secs);

    let registry = core_registry();
    let mut plugins = load_plugin_registry();
    let host = PluginHost::new();

    let (tx, rx) = mpsc::channel::<WorkerRequest>();
    let _ = std::thread::Builder::new()
        .name("glimpse-worker-stdin".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = BufReader::with_capacity(64 * 1024, stdin.lock());
            while let Ok(req) = read_worker_request(&mut reader) {
                let is_shutdown = matches!(req, WorkerRequest::Shutdown);
                if tx.send(req).is_err() || is_shutdown {
                    break;
                }
            }
        });

    let stdout = std::io::stdout();
    let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    loop {
        match rx.recv_timeout(idle_timeout) {
            Ok(WorkerRequest::Decode {
                path,
                max_redirects,
            }) => {
                let resp =
                    match decode_with_redirects(&path, &registry, &plugins, &host, max_redirects) {
                        Ok(doc) => WorkerResponse::Document {
                            document: Box::new(doc),
                        },
                        Err(err) => WorkerResponse::Error {
                            message: err.to_string(),
                        },
                    };
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            Ok(WorkerRequest::RunAction { path, action_id }) => {
                let resp = match FileProbe::from_path(&path) {
                    Ok(probe) => {
                        let cancel = CancelToken::new();
                        match plugins.try_run_format_action(&host, &probe, &action_id, &cancel) {
                            Some(mut doc) => {
                                enrich_document_highlights(&mut doc, &probe, &cancel);
                                WorkerResponse::Document {
                                    document: Box::new(doc),
                                }
                            }
                            None => WorkerResponse::Error {
                                message: format!("no plugin handled action '{action_id}'"),
                            },
                        }
                    }
                    Err(err) => WorkerResponse::Error {
                        message: err.to_string(),
                    },
                };
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            Ok(WorkerRequest::ExtractArchiveEntry {
                archive_path,
                entry_path,
            }) => {
                let cancel = CancelToken::new();
                let resp = match plugins.try_extract_archive_entry(
                    &host,
                    &archive_path,
                    &entry_path,
                    &cancel,
                ) {
                    Ok(temp_path) => WorkerResponse::ExtractedFile { temp_path },
                    Err(err) => WorkerResponse::Error {
                        message: err.to_string(),
                    },
                };
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            Ok(WorkerRequest::ReloadPlugins) => {
                plugins = load_plugin_registry();
                if write_worker_response(&mut writer, WorkerResponse::Ok).is_err() {
                    break;
                }
            }
            Ok(WorkerRequest::Shutdown) => {
                let _ = write_worker_response(&mut writer, WorkerResponse::Ok);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                info!(
                    idle_secs,
                    "glimpse-worker idle timeout reached; exiting to reclaim plugin & syntax memory"
                );
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    // Exit immediately without waiting on the blocking stdin reader thread so the OS
    // reclaims 100% of plugin DLLs, two-face SyntaxSet, and decoder allocator pages.
    std::process::exit(0);
}
