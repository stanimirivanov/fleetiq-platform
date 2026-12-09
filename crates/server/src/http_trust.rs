//! Strict bounded file and PEM parsing for configured authentication trust.
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

use reqwest::Certificate;

const MAX_CA_BUNDLE_BYTES: usize = 256 * 1024;
const MAX_CA_CERTIFICATES: usize = 32;
const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

pub(crate) fn read_certificates(path: &Path) -> Option<Vec<Certificate>> {
    let bytes = read_local_file(path, MAX_CA_BUNDLE_BYTES)?;
    let mut remaining = std::str::from_utf8(&bytes).ok()?.trim();
    let mut certificates = Vec::new();
    while !remaining.is_empty() {
        // Refuse mixed private-key/junk/partial blocks; the TLS library owns
        // PEM/DER parsing and certificate validation.
        if !remaining.starts_with(BEGIN) || certificates.len() >= MAX_CA_CERTIFICATES {
            return None;
        }
        let end = remaining.find(END)? + END.len();
        let (certificate, rest) = remaining.split_at_checked(end)?;
        let parsed = Certificate::from_pem_bundle(certificate.as_bytes()).ok()?;
        if parsed.len() != 1 {
            return None;
        }
        certificates.extend(parsed);
        remaining = rest.trim();
    }
    (!certificates.is_empty()).then_some(certificates)
}

pub(crate) fn read_local_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    // The configuration owns trusted paths. Follow the projected volume's
    // symlinks, with regular-file validation before and after the open.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= max_bytes).then_some(bytes)
}
