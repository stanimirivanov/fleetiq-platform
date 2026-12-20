//! Require fresh reports from this run of the full suite, even on a shared target.

use serde_json::Value;
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Measurements<'a> {
    root: &'a Path,
    reports: [Report; 2],
}

struct Report {
    name: &'static str,
    path: String,
    binary: &'static str,
    test: &'static str,
    valid: fn(&Value) -> bool,
}

impl Report {
    fn error(&self, reason: &str) -> String {
        let Self {
            name,
            path,
            binary,
            test,
            ..
        } = self;
        format!(
            "{path}: {reason}. Expected fleetiq.{name}-measurement.v1 from {binary} {test}. Check for missing, filtered or ignored tests and restore the reserved fixture and its workload and observations. See docs/development/verification.md#{name}-measurement-artifacts"
        )
    }
}

impl<'a> Measurements<'a> {
    pub(super) fn prepare(root: &'a Path, command: &mut Command) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "cannot name application measurements")?;
        let run = (stamp.as_nanos() << 32) | u128::from(std::process::id());
        let reports = [
            Report {
                name: "ingestion",
                path: format!("target/ingestion-measurements/tcp-{run}.json"),
                binary: "fleetiq-server",
                test: "tcp_ingestion::tests::measured::measured_bounded_tcp_envelope",
                valid: ingestion,
            },
            Report {
                name: "alert-selection",
                path: format!("target/alert-selection-measurements/selection-{run}.json"),
                binary: "fleetiq-postgres::alert_lifecycle",
                test: "measured::measured_retained_history_selection",
                valid: selection,
            },
        ];
        for report in &reports {
            let relative = &report.path;
            let mut path = root.to_path_buf();
            for component in Path::new(relative) {
                path.push(component);
                match fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Ok(metadata) if metadata.is_dir() && path != root.join(relative) => {}
                    _ => {
                        return Err(
                            report.error("expected a fresh measurement path without symlinks")
                        );
                    }
                }
            }
        }
        command.env("FLEETIQ_MEASUREMENT_RUN", run.to_string());
        Ok(Self { root, reports })
    }

    pub(super) fn verify(self) -> Result<(), String> {
        for report in self.reports {
            let name = report.name;
            let contents = super::read_regular(self.root, &report.path).map_err(|error| {
                report.error(&format!("expected a fresh {name} measurement: {error}"))
            })?;
            let data: Value = serde_json::from_str(&contents)
                .map_err(|_| report.error(&format!("invalid {name} measurement JSON")))?;
            let schema = format!("fleetiq.{name}-measurement.v1");
            if data.get("schema").and_then(Value::as_str) != Some(&schema) {
                return Err(report.error(&format!("wrong {name} measurement schema")));
            }
            if data.get("binary").and_then(Value::as_str) != Some(report.binary)
                || data.get("test").and_then(Value::as_str) != Some(report.test)
            {
                return Err(report.error(&format!("wrong {name} measurement identity")));
            }
            if !(report.valid)(&data) {
                return Err(report.error(&format!("invalid {name} measurement evidence")));
            }
        }
        Ok(())
    }
}

fn counts(data: &Value, fields: &[&str]) -> bool {
    fields.iter().all(|field| data[field].is_u64())
}

fn ingestion(data: &Value) -> bool {
    let resources = &data["resource_observations"];
    let workload = &data["workload"];
    workload["sampling_window_ms"] == 10_000
        && workload["maximum_frames"] == 512
        && data["frames"].as_u64().is_some_and(|frames| (4..=512).contains(&frames)
            && data["telemetry_frames"] == frames - 2 && data["payload_bytes"] == frames * 2)
        && data["connections"] == 2
        && data["rejected_excess_connections"] == 1
        && data["pending_after"] == 0
        && data["elapsed_ms"].is_u64()
        && data["completed_frames_per_second"].is_number()
        && counts(&data["ack_latency_us"], &["p50", "p95", "p99"])
        && resources["database_pool_size_after"].is_u64()
        // Process counters are unavailable on hosts without Linux procfs.
        && ["process_rss_before_kib", "process_rss_after_kib", "process_high_water_kib"]
            .iter().all(|field| resources.get(field).is_some_and(|v| v.is_null() || v.is_u64()))
}

fn selection(data: &Value) -> bool {
    let Some(observations) = data["observations"].as_array() else {
        return false;
    };
    let workloads = [0, 256, 4096, 32768];
    observations.len() == workloads.len()
        && observations.iter().zip(workloads).all(|(item, count)| {
            item["bulk_receipted_history"] == count
                && item["unconsumed_other_scope"] == count
                && counts(
                    item,
                    &[
                        "receipts_before",
                        "worker_idle_turn_us",
                        "worker_pending_turn_us",
                    ],
                )
                && selector(&item["fully_receipted"], 0)
                && selector(&item["pending"], 1)
        })
}

fn selector(probe: &Value, selected: u64) -> bool {
    let plan = &probe["plan"];
    probe["selected_rows"] == selected
        && probe["samples"] == 5
        && counts(&probe["latency_us"], &["min", "p50", "max"])
        && plan["execution_ms"].is_number()
        && plan["planning_ms"].is_number()
        && counts(
            plan,
            &[
                "shared_hit_blocks",
                "shared_read_blocks",
                "temp_read_blocks",
                "temp_written_blocks",
            ],
        )
        && plan["nodes"].as_array().is_some_and(|nodes| {
            !nodes.is_empty()
                && nodes.iter().all(|node| {
                    node["type"].as_str().is_some_and(|kind| !kind.is_empty())
                        && node["rows"].is_number()
                        && node["loops"].is_number()
                })
        })
}
