use super::{FORMATTER, VERSION, probe};
use crate::verification::{download, isolation::Scratch, regular_file};
use std::process::Command;
use std::{fs, path::Path};

pub(crate) fn install(root: &Path) -> Result<(), String> {
    for name in ["target", "target/tools"] {
        let path = root.join(name);
        if let Err(error) = fs::create_dir(&path)
            && error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(format!("cannot create {name}: {error}"));
        }
        directory(&path)?;
    }
    let destination = root.join(FORMATTER);
    match fs::symlink_metadata(&destination) {
        Ok(_) => {
            return validate(root, &destination).map_err(|error| {
                format!("{error}. Inspect and move aside {FORMATTER} before reinstalling.")
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect {FORMATTER}: {error}")),
    }
    let bytes = download::verified(
        &format!("https://codeload.github.com/darold/pgFormatter/tar.gz/refs/tags/v{VERSION}"),
        "563619e13294b3db55d7a98a761786024ea3609d007fa94654a69a7346b8fd67",
        4 * 1024 * 1024,
    )
    .map_err(|error| error.to_string())?;
    let tools = root.join("target/tools");
    directory(&root.join("target"))?;
    directory(&tools)?;
    let scratch = Scratch::create_in(&tools, "pgformatter")?;
    let archive = scratch.0.join("source.tar.gz");
    fs::write(&archive, bytes).map_err(|error| format!("cannot stage archive: {error}"))?;
    let stage = scratch.0.join("formatter");
    fs::create_dir(&stage).map_err(|error| format!("cannot stage formatter: {error}"))?;
    let status = Command::new("tar")
        .env_remove("TAR_OPTIONS")
        .env_remove("GZIP")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&stage)
        .args(["--strip-components=1", "--"])
        .args(
            FILES
                .iter()
                .map(|(name, _)| format!("pgFormatter-{VERSION}/{name}")),
        )
        .status()
        .map_err(|error| format!("cannot start tar: {error}"))?;
    if !status.success() {
        return Err(format!("cannot extract pgFormatter: {status}"));
    }
    validate(root, &stage)?;
    directory(&root.join("target"))?;
    directory(&tools)?;
    publish(&stage, &destination)
        .map_err(|error| format!("cannot publish {FORMATTER}: {error}"))?;
    println!("Installed pgFormatter {VERSION} at {FORMATTER}.");
    Ok(())
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn publish(stage: &Path, destination: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(
        CWD,
        stage,
        CWD,
        destination,
        RenameFlags::NOREPLACE,
    )?)
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn publish(stage: &Path, destination: &Path) -> std::io::Result<()> {
    if destination.try_exists()? {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(stage, destination)
}

fn directory(path: &Path) -> Result<(), String> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        return Err(format!(
            "{} must be a directory, never a symlink",
            path.display()
        ));
    }
    Ok(())
}

// The extracted pins allow offline reuse of legacy installs without executing
// a modified script, a substituted module or an extra file on Perl's load path.
const FILES: &[(&str, &str)] = &[
    (
        "pg_format",
        "2b7b9f67b1de0998576f27dd32d01d8f6041a6c9ceb86a765ce9ae69ecb5b92c",
    ),
    (
        "lib/pgFormatter/Beautify.pm",
        "8dd4673c2bd2a4bb008fbce5d76d6a0b05d90b1a9c4bf9b19748d725c16bd3e8",
    ),
    (
        "lib/pgFormatter/CGI.pm",
        "848d0ff4cf13a2b06c15fe7d64f7cf19e505895531335f0db1d7091689c3ba8c",
    ),
    (
        "lib/pgFormatter/CLI.pm",
        "e5bf5c799c53f8bb1b2375a782bc3ce5e586970bb67d01bdd9fdcade84d09f14",
    ),
];

fn validate(root: &Path, path: &Path) -> Result<(), String> {
    directory(path)?;
    for &(name, digest) in FILES {
        let file = regular_file(path, name)?;
        let bytes = fs::read(file).map_err(|error| format!("cannot read {name}: {error}"))?;
        download::verify(&bytes, digest).map_err(|error| format!("{name}: {error}"))?;
    }
    for (name, count) in [("", 2), ("lib", 1), ("lib/pgFormatter", 3)] {
        let entries = fs::read_dir(path.join(name))
            .map_err(|error| format!("cannot inspect {name}: {error}"))?;
        if entries.take(count + 1).count() != count {
            return Err(format!("unexpected contents in pgFormatter/{name}"));
        }
    }
    probe(root, path)?;
    Ok(())
}
