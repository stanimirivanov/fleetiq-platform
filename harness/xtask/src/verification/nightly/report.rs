//! Pin both directory descriptors. Replacing a path must never redirect cleanup or writes.
use rustix::fs::{AtFlags, CWD, Mode, OFlags, mkdirat, openat, unlinkat};
use rustix::io::Errno;
use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, OwnedFd},
};

pub(super) struct Report(OwnedFd);

fn directory(parent: impl AsFd, name: &str) -> io::Result<OwnedFd> {
    match mkdirat(&parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(error) => return Err(error.into()),
    }
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )?)
}

impl Report {
    pub(super) fn prepare() -> io::Result<Self> {
        let target = directory(CWD, "target")?;
        let report = Self(directory(target, "nightly-models")?);
        report.clear()?;
        Ok(report)
    }
    fn clear(&self) -> io::Result<()> {
        match unlinkat(&self.0, "report.json", AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
    pub(super) fn write(&self, data: &serde_json::Value) -> io::Result<()> {
        self.clear()?;
        let mut file = File::from(openat(
            &self.0,
            "report.json",
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        writeln!(file, "{data:#}")
    }
}
