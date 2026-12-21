//! Drain stdout and stderr separately. Only fixed diagnostics cross this boundary.

use super::{Measurement, Reason};
use std::{
    io::Read,
    process::{Child, Command, Output, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

fn bounded(reader: impl Read, limit: u64) -> Measurement<Vec<u8>> {
    let mut bytes = Vec::new();
    let size = reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Reason::Capture)?;
    if size as u64 > limit {
        return Err(Reason::Size);
    }
    Ok(bytes)
}

pub(super) fn read(path: &str) -> Measurement<String> {
    let mut child = Command::new("gh")
        .arg("api")
        .arg(format!(
            "repos/stanimirivanov/fleetiq-platform/actions/{path}"
        ))
        .env_remove("GH_DEBUG")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Reason::Start)?;
    let Output {
        status,
        stdout: bytes,
        stderr: diagnostics,
    } = capture(&mut child, Instant::now() + Duration::from_secs(60))?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&diagnostics);
        return Err(failure(path, &detail));
    }
    String::from_utf8(bytes).map_err(|_| Reason::Encoding)
}

fn capture(child: &mut Child, deadline: Instant) -> Measurement<Output> {
    let result = collect(child, deadline);
    if result.is_err() {
        drop(child.kill());
        child.wait().map_err(|_| Reason::Capture)?;
    }
    result
}

fn collect(child: &mut Child, deadline: Instant) -> Measurement<Output> {
    enum Stream {
        Response(Vec<u8>),
        Diagnostics(Vec<u8>),
    }

    // Receive both streams against one deadline. Joining the readers could block
    // forever if a helper inherited a pipe and kept it open after gh exited.
    let stdout = child.stdout.take().ok_or(Reason::Capture)?;
    let stderr = child.stderr.take().ok_or(Reason::Capture)?;
    let (sender, receiver) = mpsc::channel();
    let errors = sender.clone();
    thread::Builder::new()
        .spawn(move || {
            drop(errors.send(bounded(stderr, 64 * 1024).map(Stream::Diagnostics)));
        })
        .map_err(|_| Reason::Capture)?;
    thread::Builder::new()
        .spawn(move || {
            drop(sender.send(bounded(stdout, 64 * 1024 * 1024).map(Stream::Response)));
        })
        .map_err(|_| Reason::Capture)?;

    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .ok_or(Reason::Timeout)
    };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    for _ in 0..2 {
        match receiver
            .recv_timeout(remaining()?)
            .map_err(|err| match err {
                RecvTimeoutError::Timeout => Reason::Timeout,
                RecvTimeoutError::Disconnected => Reason::Capture,
            })?? {
            Stream::Response(bytes) => stdout = bytes,
            Stream::Diagnostics(bytes) => stderr = bytes,
        }
    }
    // A command may close both streams without exiting.
    loop {
        if let Some(status) = child.try_wait().map_err(|_| Reason::Capture)? {
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
        thread::sleep(remaining()?.min(Duration::from_millis(10)));
    }
}

fn failure(path: &str, detail: &str) -> Reason {
    if detail.contains("HTTP 403") || detail.contains("HTTP 401") {
        Reason::Denied
    } else if path.ends_with("/logs") {
        if detail.contains("HTTP 410") {
            Reason::Expired
        } else {
            Reason::Logs
        }
    } else {
        Reason::Metadata
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn stalled_cli_is_killed_and_reaped_at_the_deadline() {
        use std::os::unix::process::ExitStatusExt;
        // Test an idle command with open pipes and one which closed them early.
        for script in ["exec sleep 2", "exec sleep 2 >&- 2>&-"] {
            let mut child = Command::new("sh")
                .args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("fake gh");
            let result = capture(&mut child, Instant::now() + Duration::from_millis(50));
            assert_eq!(result.expect_err("idle gh"), Reason::Timeout);
            let status = child.try_wait().expect("reaped").expect("terminated");
            assert_eq!(status.signal(), Some(signal_hook::consts::SIGKILL));
        }
    }

    #[test]
    fn rejects_oversized_responses_and_discards_diagnostic_bodies() {
        assert_eq!(bounded(&b"abc"[..], 3), Ok(b"abc".to_vec()));
        assert_eq!(bounded(&b"abcd"[..], 3), Err(Reason::Size));
        let logs = "jobs/1/logs";
        for (detail, expected) in [
            ("HTTP 410 private-marker", "expired"),
            ("HTTP 403 private-marker", "permission"),
            ("private-marker", "unavailable"),
        ] {
            let message = failure(logs, detail).message();
            assert!(message.contains(expected));
            assert!(!message.contains("private-marker"));
        }
    }
}
