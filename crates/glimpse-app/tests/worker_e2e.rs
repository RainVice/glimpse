use std::{
    fs,
    io::{BufReader, BufWriter},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use glimpse_core::{RenderContext, UiNode};
use glimpse_ipc::{WorkerRequest, WorkerResponse, read_worker_response, write_worker_request};

#[test]
fn worker_decodes_reloads_and_exits_cleanly_on_shutdown() {
    let dir = std::env::temp_dir().join(format!("glimpse-worker-e2e-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let sample = dir.join("sample.bin");
    fs::write(&sample, [0x00, 0x01, 0x02, 0xFF, b'G', b'L', b'M']).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_Glimpse"))
        .arg("--worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn Glimpse --worker");

    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    write_worker_request(
        &mut stdin,
        &WorkerRequest::Open {
            path: sample.clone(),
            max_redirects: 2,
            context: RenderContext::default(),
        },
    )
    .unwrap();
    match read_worker_response(&mut stdout).unwrap() {
        WorkerResponse::View { view } => {
            assert_eq!(view.title, "sample.bin");
            assert!(matches!(view.body, UiNode::VirtualText { .. }));
        }
        other => panic!("expected View response, got {other:?}"),
    }

    write_worker_request(&mut stdin, &WorkerRequest::ReloadPlugins).unwrap();
    assert!(matches!(
        read_worker_response(&mut stdout).unwrap(),
        WorkerResponse::Ok
    ));

    write_worker_request(&mut stdin, &WorkerRequest::Shutdown).unwrap();
    assert!(matches!(
        read_worker_response(&mut stdout).unwrap(),
        WorkerResponse::Ok
    ));

    let status = child.wait().unwrap();
    assert!(status.success());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn worker_stays_resident_until_stdin_eof() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_Glimpse"))
        .arg("--worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn Glimpse --worker");

    let stdin = child.stdin.take().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        child.try_wait().unwrap().is_none(),
        "resident Glimpse --worker must remain alive while stdin is open"
    );

    drop(stdin);
    let started = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "Glimpse --worker did not exit cleanly after stdin EOF"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success());
}

#[test]
fn worker_returns_structured_error_detail_for_missing_file() {
    use glimpse_core::{ErrorSource, IssueTarget};

    let missing =
        std::env::temp_dir().join(format!("glimpse-nonexistent-{}.json", std::process::id()));
    let _ = fs::remove_file(&missing);

    let mut child = Command::new(env!("CARGO_BIN_EXE_Glimpse"))
        .arg("--worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn Glimpse --worker");

    let mut stdin = BufWriter::new(child.stdin.take().unwrap());
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    write_worker_request(
        &mut stdin,
        &WorkerRequest::Open {
            path: missing.clone(),
            max_redirects: 2,
            context: RenderContext::default(),
        },
    )
    .unwrap();

    match read_worker_response(&mut stdout).unwrap() {
        WorkerResponse::Error { message, detail } => {
            assert!(!message.is_empty());
            let info = detail.expect("worker must attach structured PreviewErrorInfo");
            assert!(matches!(
                info.source,
                ErrorSource::SystemBlocked {
                    reason: glimpse_core::SystemBlockReason::NotFound
                }
            ));
            assert_eq!(info.target_path.as_deref(), Some(missing.as_path()));
            assert!(matches!(
                info.issue_target(),
                IssueTarget::SystemBlocked {
                    reason: glimpse_core::SystemBlockReason::NotFound
                }
            ));
            assert!(info.issue_url().is_none());
        }
        other => panic!("expected Error response, got {other:?}"),
    }

    write_worker_request(&mut stdin, &WorkerRequest::Shutdown).unwrap();
    let _ = read_worker_response(&mut stdout);
    assert!(child.wait().unwrap().success());
}
