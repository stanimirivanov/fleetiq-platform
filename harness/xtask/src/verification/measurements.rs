//! Require fresh reports from this run of the full suite, even on a shared target.

use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Measurements<'a> {
    root: &'a Path,
    reports: [(&'static str, String); 2],
}

impl<'a> Measurements<'a> {
    pub(super) fn prepare(root: &'a Path, command: &mut Command) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "cannot name application measurements")?;
        let run = (stamp.as_nanos() << 32) | u128::from(std::process::id());
        let reports = [
            (
                "ingestion",
                format!("target/ingestion-measurements/tcp-{run}.json"),
            ),
            (
                "alert-selection",
                format!("target/alert-selection-measurements/selection-{run}.json"),
            ),
        ];
        for (_, relative) in &reports {
            let mut path = root.to_path_buf();
            for component in Path::new(relative) {
                path.push(component);
                match fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Ok(metadata) if metadata.is_dir() && path != root.join(relative) => {}
                    _ => {
                        return Err(format!(
                            "expected a fresh measurement path without symlinks: {relative}"
                        ));
                    }
                }
            }
        }
        command.env("FLEETIQ_MEASUREMENT_RUN", run.to_string());
        Ok(Self { root, reports })
    }

    pub(super) fn verify(self) -> Result<(), String> {
        for (name, relative) in self.reports {
            let contents = super::read_regular(self.root, &relative)
                .map_err(|error| format!("expected a fresh {name} measurement; check for missing, filtered or ignored tests: {error}"))?;
            let report: serde_json::Value = serde_json::from_str(&contents)
                .map_err(|_| format!("invalid {name} measurement"))?;
            let schema = format!("fleetiq.{name}-measurement.v1");
            if report.get("schema").and_then(serde_json::Value::as_str) != Some(&schema) {
                return Err(format!("wrong {name} measurement schema"));
            }
        }
        Ok(())
    }
}
