//! Run the independent, checksum-pinned Linux checker on private model copies.
mod evidence;
mod json;
#[cfg(test)]
mod tests;

use super::{isolation::Scratch, regular_file};
use evidence::{CheckerResult, verify};
use sha2::{Digest, Sha256};
use std::{
    env,
    fmt::Write,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

const VERSION: &str = "v0.5.4";
const DIGEST: &str = "8a1d0900f9ad920002151922337912e11f9e588a2f1196249fe40bf75370f782";

#[derive(Debug)]
enum Error {
    InvalidEvidence(String),
    Checker {
        code: Option<i32>,
        detail: String,
    },
    Operational(String),
    Io {
        context: String,
        source: std::io::Error,
    },
    Json {
        kind: &'static str,
        source: serde_json::Error,
    },
}

impl Error {
    fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidEvidence(message) | Self::Operational(message) => f.write_str(message),
            Self::Checker {
                code: Some(code),
                detail,
            } => write!(f, "Checker exit {code}: {detail}."),
            Self::Checker { code: None, detail } => {
                write!(f, "Checker terminated by signal: {detail}.")
            }
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Json { kind, source } => write!(f, "Invalid checker {kind}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            _ => None,
        }
    }
}

struct Model {
    directory: &'static str,
    file: &'static str,
    witnesses: &'static [&'static str],
}

// Independently reviewed expectations must not be derived from the models.
const MODELS: &[Model] = &[
    Model {
        directory: "alert-acknowledgement",
        file: "alert_acknowledgement.fizz",
        witnesses: &[
            "PendingReceiptVisibleOnlyInHistoryWhenFiring",
            "OriginalAuthorRetriesPendingWhileFiring",
            "LaterVersionHasItsOwnReceipt",
            "OriginalAuthorRetriesAfterResolution",
            "OriginalAuthorDeniedAfterRevocation",
            "CompetingAuthorConflicts",
            "TenantReceiptsAreIndependent",
            "CrossTenantWithoutGrantDenied",
            "UnobservedConflicts",
            "ResolvedVersionConflicts",
        ],
    },
    Model {
        directory: "durable-replay-lease-fencing",
        file: "durable_replay_lease_fencing.fizz",
        witnesses: &[
            "StaleARejectedBeforeBCommits",
            "StaleARejectedAfterBCommits",
        ],
    },
];

pub(super) fn local_archive() -> Option<PathBuf> {
    env::var_os("FIZZBEE_ARCHIVE")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn run(root: &Path) -> Result<(), String> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(format!(
            "FizzBee {VERSION} verification requires Linux x86-64."
        ));
    }
    let scratch = Scratch::create("fizzbee")?;
    let checker = install(&scratch.0, local_archive().as_deref())
        .map_err(|error| format!("FizzBee {VERSION}: FAIL — {error}"))?;
    let mut failed = false;
    for model in MODELS {
        println!("Checking {}", model.directory);
        match check_model(root, &checker, &scratch.0, model) {
            Ok(()) => println!(
                "{}: PASS ({} reachable witnesses)",
                model.directory,
                model.witnesses.len()
            ),
            Err(error) => {
                eprintln!("{}: FAIL — {error}", model.directory);
                failed = true;
            }
        }
    }
    if failed {
        Err("FizzBee model verification failed.".into())
    } else {
        Ok(())
    }
}

fn install(scratch: &Path, local: Option<&Path>) -> Result<PathBuf, Error> {
    let release = format!("fizzbee-{VERSION}-linux_x86");
    let archive = scratch.join(format!("{release}.tar.gz"));
    if let Some(local) = local {
        fs::copy(local, &archive).map_err(|e| Error::io("Cannot copy FIZZBEE_ARCHIVE", e))?;
    } else {
        let url = format!(
            "https://github.com/fizzbee-io/fizzbee/releases/download/{VERSION}/{release}.tar.gz"
        );
        let status = Command::new("curl")
            .args([
                "--disable",
                "--fail",
                "--location",
                "--proto",
                "=https",
                "--max-time",
                "180",
                "--output",
            ])
            .arg(&archive)
            .arg(url)
            .status()
            .map_err(|e| Error::io("Cannot start curl", e))?;
        if !status.success() {
            return Err(Error::Operational(format!(
                "Official checker download failed ({status})."
            )));
        }
    }
    let mut file =
        fs::File::open(&archive).map_err(|e| Error::io("Cannot open checker archive", e))?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| Error::io("Cannot hash checker archive", e))?;
        if n == 0 {
            break;
        }
        hash.update(buffer.split_at(n).0);
    }
    let mut actual = String::new();
    for byte in hash.finalize() {
        write!(actual, "{byte:02x}")
            .map_err(|_| Error::Operational("Cannot format digest.".into()))?;
    }
    if actual != DIGEST {
        return Err(Error::Operational(format!(
            "Archive SHA-256 mismatch (expected {DIGEST}, got {actual})."
        )));
    }
    println!("FizzBee {VERSION} (Linux x86-64), verified archive SHA-256 {actual}");
    let status = Command::new("tar")
        .env_remove("TAR_OPTIONS")
        .arg("-xzf")
        .arg(&archive)
        .args(["--no-same-owner", "--no-same-permissions", "-C"])
        .arg(scratch)
        .status()
        .map_err(|e| Error::io("Cannot start tar", e))?;
    if !status.success() {
        return Err(Error::Operational(format!(
            "Checker archive extraction failed ({status})."
        )));
    }
    regular_file(scratch, &format!("{release}/fizz")).map_err(Error::Operational)
}

fn check_model(root: &Path, checker: &Path, scratch: &Path, model: &Model) -> Result<(), Error> {
    let directory = scratch.join(model.directory);
    fs::create_dir(&directory).map_err(|e| Error::io("Cannot create model directory", e))?;
    let source = regular_file(
        root,
        &format!(
            "harness/model-based-testing/{}/{}",
            model.directory, model.file
        ),
    )
    .map_err(Error::Operational)?;
    fs::copy(source, directory.join(model.file)).map_err(|e| Error::io("Cannot copy model", e))?;
    let result = Command::new(checker)
        .current_dir(&directory)
        .env("TMPDIR", scratch)
        .args(["--output-dir", "states", model.file])
        .output()
        .map_err(|e| Error::io("Cannot start checker", e))?;
    let stdout = std::str::from_utf8(&result.stdout)
        .map_err(|_| Error::InvalidEvidence("Invalid checker stdout.".into()))?;
    let stderr = std::str::from_utf8(&result.stderr)
        .map_err(|_| Error::InvalidEvidence("Invalid checker stderr.".into()))?;
    print!("{stdout}");
    eprint!("{stderr}");
    verify(
        CheckerResult {
            code: result.status.code(),
            stdout,
            stderr,
        },
        &directory.join("states"),
        model.witnesses,
    )
}
