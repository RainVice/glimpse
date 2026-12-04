#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    backtrace::Backtrace,
    io::{BufReader, BufWriter, Write as _},
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

use glimpse_core::{CancelToken, ErrorSource, FileProbe, PreviewErrorInfo};
use glimpse_decoders::core_registry;
use glimpse_highlight::enrich_document_highlights;
use glimpse_ipc::{
    WORKER_PLUGIN_ENTER_MARKER, WORKER_PLUGIN_EXIT_MARKER, WorkerRequest, WorkerResponse,
    read_worker_request, write_worker_response,
};
use glimpse_plugin::{PluginHost, PluginRegistry, extract_plugin_error};
use tracing::info;

const DEFAULT_IDLE_SECS: u64 = 15;

static ACTIVE_PLUGIN: Mutex<Option<ErrorSource>> = Mutex::new(None);

fn install_worker_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info| {
        let payload = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".to_string()
        };
        let location = panic_info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let active = ACTIVE_PLUGIN.lock().ok().and_then(|g| g.clone());
        let bt = Backtrace::force_capture();

        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "glimpse-worker panic at {location}: {payload}");
        if let Some(ErrorSource::Plugin {
            id, name, version, ..
        }) = active
        {
            let _ = writeln!(stderr, "active plugin: {name} ({id} v{version})");
        }
        let _ = writeln!(stderr, "backtrace:\n{bt}");
        let _ = stderr.flush();
    }));
}

fn error_response_from_anyhow(err: anyhow::Error, path: &Path) -> WorkerResponse {
    if let Some(plugin_info) = extract_plugin_error(&err) {
        return WorkerResponse::Error {
            message: plugin_info.summary.clone(),
            detail: Some(Box::new(plugin_info.clone())),
        };
    }
    let summary = err.to_string();
    let info = PreviewErrorInfo::core("glimpse-worker", summary.clone(), format!("{err:#}"))
        .with_path(path);
    WorkerResponse::Error {
        message: summary,
        detail: Some(Box::new(info)),
    }
}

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
    install_worker_panic_hook();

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
    let host = PluginHost::new().with_lifecycle_hook(Arc::new(|manifest, entering| {
        if entering {
            let source = ErrorSource::from_manifest(manifest);
            if let Ok(mut guard) = ACTIVE_PLUGIN.lock() {
                *guard = Some(source.clone());
            }
            if let Ok(json) = serde_json::to_string(&source) {
                let mut stderr = std::io::stderr().lock();
                let _ = writeln!(stderr, "{WORKER_PLUGIN_ENTER_MARKER}{json}");
                let _ = stderr.flush();
            }
        } else {
            if let Ok(mut guard) = ACTIVE_PLUGIN.lock() {
                *guard = None;
            }
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "{WORKER_PLUGIN_EXIT_MARKER}");
            let _ = stderr.flush();
        }
    }));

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
                    Err(err) => error_response_from_anyhow(err, &path),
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
                            Ok(Some(mut doc)) => {
                                enrich_document_highlights(&mut doc, &probe, &cancel);
                                WorkerResponse::Document {
                                    document: Box::new(doc),
                                }
                            }
                            Ok(None) => {
                                let msg = format!("no plugin handled action '{action_id}'");
                                let info = PreviewErrorInfo::core(
                                    "glimpse-worker",
                                    msg.clone(),
                                    msg.clone(),
                                )
                                .with_probe(&probe);
                                WorkerResponse::Error {
                                    message: msg,
                                    detail: Some(Box::new(info)),
                                }
                            }
                            Err(err) => error_response_from_anyhow(err, &path),
                        }
                    }
                    Err(err) => error_response_from_anyhow(err.into(), &path),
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
                    Err(err) => error_response_from_anyhow(err, &archive_path),
                };
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            Ok(WorkerRequest::FormatSource {
                content,
                language_hint,
                file_name,
            }) => {
                let cancel = CancelToken::new();
                let resp = match plugins.try_format_source(
                    &host,
                    &content,
                    language_hint.as_deref(),
                    &file_name,
                    &cancel,
                ) {
                    Ok(Some(formatted)) => {
                        let highlighted_lines = glimpse_highlight::highlight_auto(
                            &formatted,
                            language_hint.as_deref(),
                            &file_name,
                            glimpse_highlight::DEFAULT_MAX_HIGHLIGHT_LINES,
                            &cancel,
                        )
                        .ok()
                        .and_then(|hl| hl.lines);
                        WorkerResponse::FormattedSource {
                            content: formatted,
                            highlighted_lines,
                        }
                    }
                    Ok(None) => {
                        let msg = format!("no installed formatter plugin supports `{file_name}`");
                        let info =
                            PreviewErrorInfo::core("glimpse-worker", msg.clone(), msg.clone());
                        WorkerResponse::Error {
                            message: msg,
                            detail: Some(Box::new(info)),
                        }
                    }
                    Err(err) => error_response_from_anyhow(err, Path::new(&file_name)),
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
