use std::{
    backtrace::Backtrace,
    cell::{Cell, RefCell},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{Mutex, Once},
};

use glimpse_core::PreviewErrorInfo;

static PANIC_HOOK_ONCE: Once = Once::new();
static ACTIVE_PREVIEW_TARGET: Mutex<Option<PathBuf>> = Mutex::new(None);
static PENDING_UI_ERROR: Mutex<Option<PreviewErrorInfo>> = Mutex::new(None);

thread_local! {
    static IN_ERROR_BOUNDARY: Cell<bool> = const { Cell::new(false) };
    static LAST_BOUNDARY_PANIC: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// Records the file currently being previewed so an uncaught panic hook or paint error
/// boundary can attach file metadata and enable the "View Raw File as Hex" fallback.
pub fn set_active_preview_target(path: Option<PathBuf>) {
    if let Ok(mut guard) = ACTIVE_PREVIEW_TARGET.lock() {
        *guard = path;
    }
}

/// Queues a caught paint/render boundary error for `GlimpseViewer::render` to promote
/// into its Error Diagnostic Panel on the very next frame.
pub fn report_paint_error(mut err: PreviewErrorInfo) {
    if err.target_path.is_none()
        && let Ok(guard) = ACTIVE_PREVIEW_TARGET.lock()
        && let Some(path) = guard.as_ref()
    {
        err = err.with_path(path);
    }
    if let Ok(mut slot) = PENDING_UI_ERROR.lock() {
        *slot = Some(err);
    }
}

pub fn take_pending_ui_error() -> Option<PreviewErrorInfo> {
    PENDING_UI_ERROR
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

pub fn clear_pending_ui_error() {
    if let Ok(mut slot) = PENDING_UI_ERROR.lock() {
        *slot = None;
    }
}

fn extract_panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal panic".to_string()
    }
}

/// Installs the global `glimpse-viewer` panic hook once.
///
/// - When a panic occurs inside [`run_error_boundary`], the hook captures the exact
///   panic message, source location, and backtrace into thread-local storage for the
///   in-window Error Diagnostic Panel without polluting `last-crash.json`.
/// - When an uncaught panic escapes elsewhere (e.g. GPUI/DirectX internals), the hook
///   persists `last-crash.json` so reopening the same file displays the full crash log.
pub fn install_viewer_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            let summary = extract_panic_payload(panic_info.payload());
            let location = panic_info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            let bt = Backtrace::force_capture();
            let details = format!("Panic at {location}:\n{summary}\n\nBacktrace:\n{bt}");

            let handled_by_boundary = IN_ERROR_BOUNDARY.with(Cell::get);
            if handled_by_boundary {
                LAST_BOUNDARY_PANIC.with(|slot| {
                    *slot.borrow_mut() = Some((summary.clone(), details.clone()));
                });
            } else {
                let mut report = PreviewErrorInfo::core("glimpse-viewer", summary, details);
                if let Ok(guard) = ACTIVE_PREVIEW_TARGET.lock()
                    && let Some(path) = guard.as_ref()
                {
                    report = report.with_path(path);
                }
                let _ = report.save_crash_report();
            }

            prev(panic_info);
        }));
    });
}

struct BoundaryScopeGuard(bool);

impl Drop for BoundaryScopeGuard {
    fn drop(&mut self) {
        IN_ERROR_BOUNDARY.with(|flag| flag.set(self.0));
    }
}

/// Executes a UI render or paint closure inside a panic-catching Error Boundary,
/// converting any unexpected Rust panic into a structured [`PreviewErrorInfo`].
pub fn run_error_boundary<T>(
    component: &'static str,
    target_path: Option<&Path>,
    f: impl FnOnce() -> T,
) -> Result<T, Box<PreviewErrorInfo>> {
    let prev = IN_ERROR_BOUNDARY.with(|flag| {
        let old = flag.get();
        flag.set(true);
        old
    });
    let _guard = BoundaryScopeGuard(prev);
    LAST_BOUNDARY_PANIC.with(|slot| {
        *slot.borrow_mut() = None;
    });

    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(val) => Ok(val),
        Err(payload) => {
            let captured = LAST_BOUNDARY_PANIC.with(|slot| slot.borrow_mut().take());
            let (summary, details) = captured.unwrap_or_else(|| {
                let msg = extract_panic_payload(payload.as_ref());
                (msg.clone(), msg)
            });
            let mut info = PreviewErrorInfo::core(component, summary, details);
            if let Some(path) = target_path {
                info = info.with_path(path);
            }
            Err(Box::new(info))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_boundary_catches_panic_with_details() {
        install_viewer_panic_hook();
        let err = run_error_boundary("glimpse-viewer::test", None, || -> i32 {
            panic!("synthetic render failure");
        })
        .unwrap_err();
        assert_eq!(err.summary, "synthetic render failure");
        assert!(err.details.contains("synthetic render failure"));
        assert!(err.source.is_core());
    }
}
