//! Only validated request identifiers and fixed labels belong in diagnostics.
use super::Attempt;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reason {
    Incomplete,
    Inconsistent,
    Checkout,
    Event,
    Job,
    Restore,
    Verification,
    Total,
    Pattern,
    Count,
    Duration,
    Capture,
    Timeout,
    Size,
    Start,
    Encoding,
    Denied,
    Expired,
    Logs,
    Metadata,
}

impl Reason {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Incomplete => "Require a successful attempt with complete job metadata",
            Self::Inconsistent => "Inconsistent run or attempt metadata",
            Self::Checkout => "Missing tested SHA",
            Self::Event => "Unsupported workflow event",
            Self::Job => "Missing or ambiguous Rust job",
            Self::Restore => "Missing cache step",
            Self::Verification => "Missing verification",
            Self::Total => "Invalid total runner time",
            Self::Pattern => "Invalid evidence pattern",
            Self::Count => "Invalid Nextest count",
            Self::Duration => "Invalid duration",
            Self::Capture => "Cannot capture GitHub CLI response",
            Self::Timeout => "GitHub CLI timed out. Check connectivity and retry",
            Self::Size => "GitHub CLI response exceeded the size limit",
            Self::Start => "Cannot start GitHub CLI",
            Self::Encoding => "Invalid GitHub response encoding",
            Self::Denied => "GitHub denied access. Check Actions read permission",
            Self::Expired => "Job logs expired or removed (HTTP 410)",
            Self::Logs => "Job logs unavailable. Check retention and Actions read permission",
            Self::Metadata => "Cannot read GitHub attempt metadata",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub attempt: Attempt,
    pub role: Option<&'static str>,
    pub reason: Reason,
}

impl fmt::Display for Failure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.attempt.id, self.attempt.number)?;
        if let Some(role) = self.role {
            write!(out, " ({role})")?;
        }
        write!(out, ": {}", self.reason.message())
    }
}
