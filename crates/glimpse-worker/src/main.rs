#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    io::{BufReader, BufWriter},
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

use glimpse_core::{CancelToken, FileProbe};
use glimpse_decoders::core_registry;
use glimpse_highlight::enrich_document_highlights;
use glimpse_ipc::{WorkerRequest, WorkerResponse, read_worker_request, write_worker_response};
use glimpse_plugin::{PluginHost, PluginRegistry};
use tracing::info;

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
    let mut plugins = PluginRegistry::load_default();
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
                let cancel = CancelToken::new();
                let resp = match plugins.decode_with_fallback(
                    &host,
                    &registry,
                    &path,
                    max_redirects,
                    &cancel,
                    enrich_document_highlights,
                ) {
                    Ok((_, doc)) => WorkerResponse::Document {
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
                plugins = PluginRegistry::load_default();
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
