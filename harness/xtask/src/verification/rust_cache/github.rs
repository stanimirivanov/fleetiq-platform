//! Drain stdout and stderr separately. Only fixed diagnostics cross this boundary.

use super::Measurement;
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
};

const CAPTURE: &str = "Cannot capture GitHub CLI response";

fn bounded(reader: impl Read, limit: u64) -> Measurement<Vec<u8>> {
    let mut bytes = Vec::new();
    let size = reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CAPTURE)?;
    if size as u64 > limit {
        return Err("GitHub CLI response exceeded the size limit");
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
        .map_err(|_| "Cannot start GitHub CLI")?;
    let stdout = child.stdout.take().ok_or(CAPTURE)?;
    let stderr = child.stderr.take().ok_or(CAPTURE)?;
    let errors = thread::spawn(move || bounded(stderr, 64 * 1024));
    let response = bounded(stdout, 64 * 1024 * 1024);
    if response.is_err() {
        drop(child.kill());
    }
    let status = child.wait().map_err(|_| CAPTURE)?;
    let diagnostics = errors.join().map_err(|_| CAPTURE)??;
    let bytes = response?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&diagnostics);
        return Err(failure(path, &detail));
    }
    String::from_utf8(bytes).map_err(|_| "Invalid GitHub response encoding")
}

fn failure(path: &str, detail: &str) -> &'static str {
    if detail.contains("HTTP 403") || detail.contains("HTTP 401") {
        "GitHub denied access. Check Actions read permission"
    } else if path.ends_with("/logs") {
        if detail.contains("HTTP 410") {
            "Job logs expired or removed (HTTP 410)"
        } else {
            "Job logs unavailable. Check retention and Actions read permission"
        }
    } else {
        "Cannot read GitHub attempt metadata"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_oversized_responses_and_discards_diagnostic_bodies() {
        assert_eq!(bounded(&b"abc"[..], 3), Ok(b"abc".to_vec()));
        assert!(bounded(&b"abcd"[..], 3).is_err());
        let logs = "jobs/1/logs";
        for (detail, expected) in [
            ("HTTP 410 private-marker", "expired"),
            ("HTTP 403 private-marker", "permission"),
            ("private-marker", "unavailable"),
        ] {
            let message = failure(logs, detail);
            assert!(message.contains(expected));
            assert!(!message.contains("private-marker"));
        }
    }
}
