use std::{
    backtrace::Backtrace,
    io::{BufReader, BufWriter, Write as _},
    path::Path,
    sync::{Arc, Mutex, mpsc},
};

use glimpse_core::{CancelToken, ErrorSource, PreviewErrorInfo};
use glimpse_ipc::{
    WORKER_PLUGIN_ENTER_MARKER, WORKER_PLUGIN_EXIT_MARKER, WorkerRequest, WorkerResponse,
    can_passthrough_native_view_wire, read_worker_request, write_worker_raw_native_view_frame,
    write_worker_response,
};
use glimpse_plugin::{
    DispatchArgs, DispatchOutcome, OpenRawOutcome, PluginHost, PluginRegistry, extract_plugin_error,
};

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

fn error_response_from_anyhow(err: anyhow::Error, path: Option<&Path>) -> WorkerResponse {
    if let Some(plugin_info) = extract_plugin_error(&err) {
        return WorkerResponse::Error {
            message: plugin_info.summary.clone(),
            detail: Some(Box::new(plugin_info.clone())),
        };
    }
    let summary = err.to_string();
    let mut info = PreviewErrorInfo::from_anyhow_or_core("glimpse-worker", &err);
    if let Some(p) = path {
        info = info.with_path(p);
    }
    WorkerResponse::Error {
        message: summary,
        detail: Some(Box::new(info)),
    }
}

fn load_worker_registry() -> PluginRegistry {
    let mut reg = PluginRegistry::load_default();
    reg.set_builtin_capability_fallback(Arc::new(|cap_name, payload| {
        if cap_name != glimpse_core::cap::TEXT_HIGHLIGHT {
            return None;
        }
        let req: glimpse_core::HighlightRequest = serde_json::from_value(payload.clone()).ok()?;
        let resp = glimpse_builtin::highlight_request(&req);
        serde_json::to_value(resp).ok()
    }));
    reg
}

pub fn run_worker() {
    install_worker_panic_hook();

    let log_level = glimpse_core::resolve_rust_log_level("glimpse_worker", "warn")
        .parse::<tracing::level_filters::LevelFilter>()
        .unwrap_or(tracing::level_filters::LevelFilter::WARN);
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(log_level)
        .init();

    let mut plugins = load_worker_registry();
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

    let active_cancel: Arc<Mutex<Option<CancelToken>>> = Arc::new(Mutex::new(None));
    let cancel_for_reader = Arc::clone(&active_cancel);
    let (tx, rx) = mpsc::channel::<WorkerRequest>();
    let _ = std::thread::Builder::new()
        .name("glimpse-worker-stdin".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = BufReader::with_capacity(64 * 1024, stdin.lock());
            while let Ok(req) = read_worker_request(&mut reader) {
                if matches!(req, WorkerRequest::Cancel) {
                    if let Ok(guard) = cancel_for_reader.lock()
                        && let Some(token) = guard.as_ref()
                    {
                        token.cancel();
                    }
                    // Cancel is fire-and-forget and never enqueued or answered with its own frame.
                    continue;
                }
                let is_shutdown = matches!(req, WorkerRequest::Shutdown);
                if is_shutdown
                    && let Ok(guard) = cancel_for_reader.lock()
                    && let Some(token) = guard.as_ref()
                {
                    token.cancel();
                }
                if tx.send(req).is_err() || is_shutdown {
                    break;
                }
            }
        });

    let stdout = std::io::stdout();
    let mut writer = BufWriter::with_capacity(256 * 1024, stdout.lock());

    while let Ok(req) = rx.recv() {
        match req {
            WorkerRequest::Open {
                path,
                max_redirects,
                context,
            } => {
                let cancel = CancelToken::new();
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = Some(cancel.clone());
                }
                let outcome = plugins.open_with_fallback_raw(
                    &host,
                    &path,
                    max_redirects,
                    &context,
                    &cancel,
                    can_passthrough_native_view_wire,
                );
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = None;
                }
                if cancel.is_cancelled() {
                    if write_worker_response(&mut writer, WorkerResponse::Cancelled).is_err() {
                        break;
                    }
                    continue;
                }
                match outcome {
                    Ok(OpenRawOutcome::RawNativeView(wire)) => {
                        if write_worker_raw_native_view_frame(&mut writer, &wire).is_err() {
                            break;
                        }
                    }
                    Ok(OpenRawOutcome::View(view)) => {
                        if write_worker_response(&mut writer, WorkerResponse::View { view })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(err) => {
                        if write_worker_response(
                            &mut writer,
                            error_response_from_anyhow(err, Some(&path)),
                        )
                        .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            WorkerRequest::Dispatch {
                plugin_id,
                path,
                session_state,
                event_id,
                payload,
                context,
            } => {
                let cancel = CancelToken::new();
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = Some(cancel.clone());
                }
                let outcome = plugins.dispatch(
                    &host,
                    DispatchArgs {
                        plugin_id: &plugin_id,
                        path: &path,
                        session_state,
                        event_id: &event_id,
                        payload,
                        ctx: &context,
                    },
                    &cancel,
                );
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = None;
                }
                let resp = if cancel.is_cancelled() {
                    WorkerResponse::Cancelled
                } else {
                    match outcome {
                        Ok(DispatchOutcome::View(view)) => WorkerResponse::View { view },
                        Ok(DispatchOutcome::Effects {
                            effects,
                            session_state,
                        }) => WorkerResponse::Effects {
                            effects,
                            session_state,
                        },
                        Err(err) => error_response_from_anyhow(err, Some(&path)),
                    }
                };
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            WorkerRequest::CallCapability {
                capability,
                plugin_id,
                payload,
                context,
            } => {
                let cancel = CancelToken::new();
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = Some(cancel.clone());
                }
                let resp = match serde_json::from_str::<serde_json::Value>(&payload) {
                    Ok(val) => {
                        let outcome = plugins.call_capability(
                            &host,
                            &capability,
                            plugin_id.as_deref(),
                            val,
                            &context,
                            &cancel,
                        );
                        if cancel.is_cancelled() {
                            WorkerResponse::Cancelled
                        } else {
                            match outcome {
                                Ok(Some(out_val)) => WorkerResponse::Capability {
                                    payload: Some(out_val.to_string()),
                                },
                                Ok(None) => WorkerResponse::Capability { payload: None },
                                Err(err) => error_response_from_anyhow(err, None),
                            }
                        }
                    }
                    Err(err) => error_response_from_anyhow(err.into(), None),
                };
                if let Ok(mut guard) = active_cancel.lock() {
                    *guard = None;
                }
                if write_worker_response(&mut writer, resp).is_err() {
                    break;
                }
            }
            WorkerRequest::ReloadPlugins => {
                plugins = load_worker_registry();
                if write_worker_response(&mut writer, WorkerResponse::Ok).is_err() {
                    break;
                }
            }
            WorkerRequest::Cancel => {}
            WorkerRequest::Shutdown => {
                let _ = write_worker_response(&mut writer, WorkerResponse::Ok);
                break;
            }
        }
    }

    std::process::exit(0);
}
