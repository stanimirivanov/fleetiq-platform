//! Download small pinned tool archives into memory before exposing any bytes.
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    process::{Command, ExitStatus, Stdio},
};

#[derive(Debug)]
pub(super) enum Error {
    Io(io::Error),
    Transfer(ExitStatus),
    TooLarge(u64),
    Checksum,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "curl I/O failed: {error}"),
            Self::Transfer(status) => write!(f, "download failed: curl exited with {status}"),
            Self::TooLarge(limit) => write!(f, "download exceeds {limit} bytes"),
            Self::Checksum => f.write_str("SHA-256 checksum mismatch"),
        }
    }
}

pub(super) fn verified(url: &str, digest: &str, limit: u64) -> Result<Vec<u8>, Error> {
    // Restart connection, timeout and interrupted transfer failures with
    // fresh buffers. curl cannot rewind a pipe between its own retries.
    let mut retries = 2;
    loop {
        match attempt(url, limit) {
            Err(Error::Transfer(status))
                if retries > 0 && matches!(status.code(), Some(6 | 7 | 18 | 28 | 52 | 56)) =>
            {
                retries -= 1;
            }
            result => {
                let bytes = result?;
                verify(&bytes, digest)?;
                return Ok(bytes);
            }
        }
    }
}

fn attempt(url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    let mut child = Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--connect-timeout",
            "10",
            "--max-time",
            "60",
            "--max-filesize",
        ])
        .arg(limit.to_string())
        .arg("--url")
        .arg(url)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(Error::Io)?;
    // Older curl versions only enforce --max-filesize for known content lengths.
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .ok_or_else(|| Error::Io(io::Error::other("missing curl output")))?
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(Error::Io)?;
    read.map_err(Error::Io)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge(limit));
    }
    if !status.success() {
        return Err(Error::Transfer(status));
    }
    Ok(bytes)
}

pub(super) fn verify(bytes: &[u8], digest: &str) -> Result<(), Error> {
    use std::fmt::Write;
    let mut actual = String::new();
    for byte in Sha256::digest(bytes) {
        write!(actual, "{byte:02x}").map_err(|_| Error::Checksum)?;
    }
    if actual != digest {
        return Err(Error::Checksum);
    }
    Ok(())
}
